//! Checks the core against a real router. Everything only reads, except
//! `setup` and `wake`.

use std::io::Write;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use klingeldraht_core::calls::Kind;
use klingeldraht_core::monitor::{self, Event, Update};
use klingeldraht_core::phonebook::Directory;
use klingeldraht_core::router::Woken;
use klingeldraht_core::{Access, Endpoint, Error, Router, discovery};

#[derive(Parser)]
#[command(version, about = "Checks Klingeldraht against a router")]
struct Args {
    /// Address of the router; searched for if missing
    #[arg(long, global = true)]
    host: Option<String>,
    #[arg(long, global = true, default_value_t = 49000)]
    port: u16,
    #[arg(long, global = true, default_value_t = 1012)]
    monitor_port: u16,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Model and internet connection, without a login
    Status,
    /// Create the login for Klingeldraht on the router (changes the router)
    Setup,
    /// Remove the stored login from this computer
    Forget,
    /// Try everything that only reads; prints counts, no names or numbers
    Check,
    Calls,
    Messages,
    Phonebook,
    Hosts,
    /// Show calls while they ring
    Monitor {
        /// Hide names and numbers
        #[arg(long)]
        private: bool,
    },
    /// Wake a device
    Wake {
        mac: String,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Args::parse()).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("Error: {e}");
            if let Error::CertificateChanged { expected, found } = &e {
                eprintln!("Before: {expected}\nNow:    {found}");
            }
            ExitCode::FAILURE
        }
    }
}

async fn endpoint(args: &Args) -> Result<Endpoint, Error> {
    match &args.host {
        Some(host) => Ok(Endpoint {
            host: host.clone(),
            http_port: args.port,
            monitor_port: args.monitor_port,
        }),
        None => discovery::find().await,
    }
}

async fn stored() -> Result<Router, Error> {
    let access = Access::load().await?.ok_or(Error::LoginRequired)?;
    Router::open(&access).await
}

async fn run(args: Args) -> Result<bool, Error> {
    match &args.command {
        Command::Status => {
            let router = Router::connect(&endpoint(&args).await?).await?;
            println!("{} at {}", router.model(), router.endpoint().host);
            let gateway = router.gateway().await?;
            let online = gateway.state().await?;
            let rates = gateway.rates().await?;
            println!(
                "{}, for {} h, down {:.1} Mbit/s, up {:.1} Mbit/s",
                if online.connected {
                    "Connected"
                } else {
                    "Not connected"
                },
                online.uptime.as_secs() / 3600,
                megabits(rates.down),
                megabits(rates.up)
            );
            println!("Certificate {}", router.fetch_fingerprint().await?);
            println!(
                "Users offered for the login: {}",
                router.users().await?.len()
            );
        }
        Command::Setup => return setup(&args).await,
        Command::Forget => {
            Access::forget().await?;
            println!("Removed here. On the router, remove the app in its own interface.");
        }
        Command::Check => return check(&stored().await?).await,
        Command::Calls => {
            let router = stored().await?;
            let directory = router.directory().await?;
            for call in router.calls().await? {
                let number = call.number.as_deref();
                println!(
                    "{}  {:<15} {:>4} min  {}  {}",
                    date(call.date),
                    format!("{:?}", call.kind),
                    call.minutes,
                    number.unwrap_or("withheld"),
                    call.name
                        .as_deref()
                        .or_else(|| directory.name(number?))
                        .unwrap_or_default()
                );
            }
        }
        Command::Messages => {
            let router = stored().await?;
            for machine in router.machines().await? {
                println!(
                    "{} ({})",
                    machine.name,
                    if machine.enabled { "on" } else { "off" }
                );
                for m in router.messages(machine.index).await? {
                    let mark = if m.new { "new" } else { "" };
                    println!(
                        "  {}  {mark:<3}  {}  {}",
                        date(m.date),
                        m.number.as_deref().unwrap_or("withheld"),
                        m.name.unwrap_or_default()
                    );
                }
            }
        }
        Command::Phonebook => {
            for contact in stored().await?.contacts().await? {
                let numbers: Vec<_> = contact.numbers.into_iter().map(|n| n.number).collect();
                println!("{}: {}", contact.name, numbers.join(", "));
            }
        }
        Command::Hosts => {
            for host in stored().await?.hosts().await? {
                println!(
                    "{:<3} {:<30} {:<15} {:<17} {:?} {} Mbit/s",
                    if host.active { "on" } else { "off" },
                    host.name,
                    host.ip.unwrap_or_default(),
                    host.mac.unwrap_or_default(),
                    host.link,
                    host.speed
                );
            }
        }
        Command::Monitor { private } => return watch(&args, *private).await,
        Command::Wake { mac } => match stored().await?.wake(mac).await? {
            Woken::ByRouter => println!("Sent by the router"),
            Woken::Locally => println!("The router does not allow it, sent from here"),
        },
    }
    Ok(true)
}

fn megabits(bytes: u64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let bytes = bytes as f64;
    bytes * 8.0 / 1e6
}

fn date(date: Option<chrono::NaiveDateTime>) -> String {
    date.map_or_else(
        || "-".repeat(16),
        |d| d.format("%Y-%m-%d %H:%M").to_string(),
    )
}

fn ask(question: &str) -> Result<String, Error> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

async fn setup(args: &Args) -> Result<bool, Error> {
    let router = Router::connect(&endpoint(args).await?).await?;
    println!("{} at {}", router.model(), router.endpoint().host);
    println!("This creates an app login named Klingeldraht on the router. It can use the");
    println!("phone functions and restricted settings, only from the home network, and it");
    println!("is stored in the keyring. Your own password is used once and not kept.");
    if ask("Type yes to go on: ")? != "yes" {
        println!("Nothing changed.");
        return Ok(false);
    }
    let users = router.users().await.unwrap_or_default();
    let last = users
        .iter()
        .find(|u| u.last)
        .map(|u| u.name.clone())
        .unwrap_or_default();
    let mut user = ask(&format!("User [{last}]: "))?;
    if user.is_empty() {
        user = last;
    }
    let password = rpassword::prompt_password("Password: ")?;
    let access = router.set_up(&user, password.into()).await?;
    println!("Done. The login {} works and is stored.", access.username);
    Ok(true)
}

/// One line per function: what works and what the router refuses.
async fn check(router: &Router) -> Result<bool, Error> {
    let mut good = true;
    let mut report = |name: &str, result: Result<String, Error>| {
        good &= result.is_ok();
        match result {
            Ok(text) => println!("ok      {name}: {text}"),
            Err(e) => println!("FAILED  {name}: {e}"),
        }
    };
    println!("{}", router.model());
    // The name of the login is random, the rights are the point here.
    report(
        "rights",
        router
            .current_user()
            .await
            .map(|(_, rights)| rights.replace(['\n', '\t'], "")),
    );
    let internet = match router.gateway().await {
        Ok(gateway) => gateway.state().await,
        Err(e) => Err(e),
    };
    let carrier = internet.as_ref().map(|i| i.carrier).unwrap_or_default();
    report(
        "connection",
        internet.map(|i| {
            format!(
                "connected: {}, {:?}, {}/{} Mbit/s, IPv4 {}, IPv6 {}",
                i.connected,
                i.carrier,
                i.max_down / 1_000_000,
                i.max_up / 1_000_000,
                i.ipv4.is_some(),
                i.ipv6.is_some()
            )
        }),
    );
    let reading = match router.gateway().await {
        Ok(gateway) => gateway.reading().await,
        Err(e) => Err(e),
    };
    report(
        "counters",
        reading.map(|r| {
            format!(
                "bytes counted: {}, uptime known: {}, IPv4 {}, prefix {}",
                r.total.is_some(),
                r.uptime.is_some(),
                r.ipv4.is_some(),
                r.prefix.is_some()
            )
        }),
    );
    report("line", router.line(carrier).await.map(|l| format!("{l:?}")));
    report(
        "wireless networks",
        router.networks().await.map(|networks| {
            networks
                .iter()
                .map(|n| {
                    format!(
                        "{:?}{} {}",
                        n.band,
                        if n.guest { " guest" } else { "" },
                        if n.enabled { "on" } else { "off" }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        }),
    );
    let calls = router.calls().await;
    report(
        "calls",
        calls
            .as_ref()
            .map_err(|e| Error::Answer(e.to_string()))
            .map(|calls| {
                let count = |kind| calls.iter().filter(|c| c.kind == kind).count();
                format!(
                    "{} ({} missed, {} incoming, {} outgoing), {} without a date",
                    calls.len(),
                    count(Kind::Missed),
                    count(Kind::Incoming),
                    count(Kind::Outgoing),
                    calls.iter().filter(|c| c.date.is_none()).count()
                )
            }),
    );
    report(
        "area code",
        router
            .region()
            .await
            .map(|r| format!("known: {}", !r.area.is_empty())),
    );
    let directory = router.directory().await;
    report(
        "phone book",
        directory
            .as_ref()
            .map(|d| format!("{} numbers", d.len()))
            .map_err(|e| Error::Answer(e.to_string())),
    );
    if let (Ok(calls), Ok(directory)) = (&calls, &directory) {
        report("names", Ok(compare_names(calls, directory)));
    }
    report(
        "blocked numbers",
        router
            .blocked()
            .await
            .map(|b| format!("{} entries", b.len())),
    );
    report(
        "dialling help",
        router.dialling_phone().await.map(|phone| {
            if phone.is_some() {
                "a phone is chosen"
            } else {
                "off"
            }
            .to_owned()
        }),
    );
    match router.machines().await {
        Ok(machines) => {
            for machine in machines {
                report(
                    &format!("answering machine {}", machine.index),
                    router.messages(machine.index).await.map(|m| {
                        format!(
                            "{} messages, {} new, {} with a recording",
                            m.len(),
                            m.iter().filter(|m| m.new).count(),
                            m.iter().filter(|m| m.path.is_some()).count()
                        )
                    }),
                );
            }
        }
        Err(e) => report("answering machines", Err(e)),
    }
    report(
        "devices",
        router.hosts().await.map(|h| {
            format!(
                "{}, {} connected",
                h.len(),
                h.iter().filter(|h| h.active).count()
            )
        }),
    );
    // Only read, and only counted.
    match router.hosts().await {
        Err(e) => report("parental controls", Err(e)),
        Ok(mut hosts) => {
            let networks = router.networks().await.unwrap_or_default();
            report(
                "signal",
                router.add_radio(&mut hosts, &networks).await.map(|()| {
                    let with = |f: fn(&klingeldraht_core::hosts::Radio) -> bool| {
                        hosts
                            .iter()
                            .filter(|h| h.radio.as_ref().is_some_and(f))
                            .count()
                    };
                    format!(
                        "{} devices, {} without a band",
                        with(|_| true),
                        with(|r| r.band == klingeldraht_core::wlan::Band::Unknown)
                    )
                }),
            );
            report(
                "phones",
                match (router.phones().await, router.dialling_phone().await) {
                    (Ok(all), Ok(set)) => Ok(format!(
                        "{}, dialling help on: {}, its phone is one of them: {}",
                        all.len(),
                        set.is_some(),
                        set.is_some_and(|s| all.contains(&s))
                    )),
                    (Err(e), _) | (_, Err(e)) => Err(e),
                },
            );
            let started = std::time::Instant::now();
            report(
                "mesh",
                router.mesh().await.map(|mesh| {
                    mesh.complete(&mut hosts);
                    let active = || hosts.iter().filter(|h| h.active);
                    format!(
                        "{} stations, {} unreachable, {} of {} connected devices placed, {} through a repeater, {} with a signal, {} ms",
                        mesh.stations.len(),
                        mesh.stations
                            .iter()
                            .filter(|s| !s.master && s.uplink.is_none())
                            .count(),
                        active().filter(|h| mesh.place(h).is_some()).count(),
                        active().count(),
                        active().filter(|h| h.via.is_some()).count(),
                        active().filter(|h| h.radio.is_some()).count(),
                        started.elapsed().as_millis()
                    )
                }),
            );
            let of = |f: fn(&klingeldraht_core::hosts::Internet) -> bool| {
                hosts
                    .iter()
                    .filter(|h| h.internet.as_ref().is_some_and(f))
                    .count()
            };
            report(
                "internet access",
                Ok(format!(
                    "known of {}, {} blocked, {} can be changed, this computer found: {}",
                    of(|_| true),
                    of(|i| i.blocked),
                    of(|i| i.editable),
                    hosts.iter().any(|h| h.own)
                )),
            );
            report(
                "profiles",
                router.profiles().await.map(|p| {
                    let limited = p.iter().filter(|p| p.limited).count();
                    format!("{}, {limited} with limited time", p.len())
                }),
            );
            if let Some(mac) = hosts.iter().find(|h| h.own).and_then(|h| h.mac.clone()) {
                report(
                    "this computer",
                    router.device(&mac).await.map(|d| {
                        format!(
                            "profile found: {}, budget: {}",
                            d.profiles.iter().any(|p| p.id == d.profile),
                            d.times.budget.is_some()
                        )
                    }),
                );
                report(
                    "wake on access",
                    router
                        .wakes_on_access(&mac)
                        .await
                        .map(|_| "can be read".into()),
                );
            }
        }
    }
    report(
        "settings",
        router.basics().await.map(|b| {
            format!(
                "{} answering machines, {} diversions, {} alarms, Wi-Fi switch: {}",
                b.answering.len(),
                b.diversions.len(),
                b.alarms.len(),
                b.wifi.is_some()
            )
        }),
    );
    let port = (
        router.endpoint().host.as_str(),
        router.endpoint().monitor_port,
    );
    report(
        "names in the internet",
        router.outside_names().await.map(|n| n.len().to_string()),
    );
    report(
        "call monitor",
        tokio::net::TcpStream::connect(port)
            .await
            .map(|_| "open".into())
            .map_err(Error::from),
    );
    Ok(good)
}

/// How often our lookup agrees with the name the router put in the list.
fn compare_names(calls: &[klingeldraht_core::calls::Call], directory: &Directory) -> String {
    let (mut same, mut other, mut missing) = (0, 0, 0);
    for call in calls {
        let (Some(number), Some(name)) = (&call.number, &call.name) else {
            continue;
        };
        match directory.name(number) {
            Some(found) if found == name => same += 1,
            Some(_) => other += 1,
            None => missing += 1,
        }
    }
    format!("{same} as in the call list, {other} different, {missing} not found")
}

async fn watch(args: &Args, private: bool) -> Result<bool, Error> {
    let endpoint = endpoint(args).await?;
    let directory = match stored().await {
        Ok(router) => {
            let mut directory = router.directory().await.unwrap_or_default();
            directory.learn(&router.calls().await.unwrap_or_default());
            directory
        }
        Err(_) => Directory::default(),
    };
    let show = |number: &str| match (private, directory.name(number)) {
        (true, name) => format!("(hidden, name known: {})", name.is_some()),
        (false, Some(name)) => format!("{name}, {number}"),
        (false, None) => number.to_owned(),
    };
    let (sender, mut updates) = tokio::sync::mpsc::channel(16);
    tokio::spawn(monitor::watch(endpoint.host, endpoint.monitor_port, sender));
    println!("Ctrl+C ends.");
    while let Some(update) = updates.recv().await {
        let now = chrono::Local::now().format("%H:%M:%S");
        match update {
            Update::Connected => println!("{now}  Waiting for calls"),
            Update::Disconnected { refused: true } => {
                println!("{now}  The call monitor is off. Dial #96*5* on a phone to switch it on.");
            }
            Update::Disconnected { refused: false } => {
                println!("{now}  Connection lost, trying again")
            }
            Update::Call(Event::Ring {
                connection, caller, ..
            }) => {
                println!(
                    "{now}  [{connection}] Rings: {}",
                    caller.as_deref().map_or("withheld".into(), show)
                );
            }
            Update::Call(Event::Dial {
                connection, called, ..
            }) => {
                println!("{now}  [{connection}] Dials: {}", show(&called));
            }
            Update::Call(Event::Connect {
                connection,
                extension,
            }) => {
                println!("{now}  [{connection}] Taken by {extension}");
            }
            Update::Call(Event::Disconnect {
                connection,
                seconds,
            }) => {
                println!("{now}  [{connection}] Over after {seconds} s");
            }
        }
    }
    Ok(true)
}
