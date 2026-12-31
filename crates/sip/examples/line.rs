//! A phone without sound, to try the login and calls by hand:
//! `line HOST PORT USER`, with the password in `SIP_PASSWORD`.
//! Then `dial NUMBER`, `take` and `end`.

use klingeldraht_sip::{Account, Codec, Command, Event, Local, next_id, run};
use tokio::io::{AsyncBufReadExt, BufReader, stdin};
use tokio::sync::mpsc;

#[tokio::main]
async fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [host, port, username] = &arguments[..] else {
        return eprintln!("HOST PORT USER");
    };
    let account = Account {
        host: host.clone(),
        port: port.parse().expect("a port"),
        username: username.clone(),
        password: std::env::var("SIP_PASSWORD").expect("SIP_PASSWORD"),
    };
    let (commands, receiver) = mpsc::channel(8);
    let (sender, mut events) = mpsc::channel(8);
    let agent = tokio::spawn(run(account, receiver, sender));
    let mut lines = BufReader::new(stdin()).lines();
    let mut current = 0;
    let local = Local {
        port: 40_000,
        codecs: vec![Codec::Alaw],
    };
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { break };
                println!("{event:?}");
                if let Event::Incoming { id, .. } = event {
                    current = id;
                }
            }
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break };
                let local = local.clone();
                let command = match line.trim() {
                    "take" => Command::Answer { id: current, local },
                    "end" => Command::HangUp(current),
                    text => {
                        current = next_id();
                        let number = text.trim_start_matches("dial ").to_owned();
                        Command::Dial { id: current, number, local }
                    }
                };
                let _ = commands.send(command).await;
            }
        }
    }
    drop(commands);
    let _ = agent.await;
}
