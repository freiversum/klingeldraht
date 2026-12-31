//! Invented people, numbers and devices. The numbers come from the blocks
//! the Bundesnetzagentur reserves for films and books.

use chrono::{Duration, Local};

/// Date in the format of the router, so many minutes before the first use.
/// Dates of old calls do not move on.
fn ago(minutes: i64) -> String {
    static START: std::sync::LazyLock<chrono::DateTime<Local>> =
        std::sync::LazyLock::new(Local::now);
    (*START - Duration::minutes(minutes))
        .format("%d.%m.%y %H:%M")
        .to_string()
}

/// `fax`: a new fax came in just now. `missed`: callers since the start.
/// `forgotten`: somebody deleted the list before that.
pub fn calls(fax: bool, missed: &[String], forgotten: bool) -> String {
    // id, type, other number, name, device, port, minutes ago, duration
    let mut calls = vec![
        (
            6,
            2,
            "03023125014",
            "Praxis Dr. Lindner",
            "",
            "",
            20,
            "0:00",
        ),
        (
            5,
            1,
            "03023125014",
            "Praxis Dr. Lindner",
            "Anrufbeantworter 1",
            "40",
            19,
            "0:01",
        ),
        (
            4,
            1,
            "01713920021",
            "Jonas Albrecht",
            "Mobilteil 1",
            "10",
            107,
            "0:04",
        ),
        (
            3,
            3,
            "04066969118",
            "Marlene Vogt",
            "Mobilteil 1",
            "10",
            1500,
            "0:12",
        ),
        (2, 2, "02214710233", "", "", "", 1700, "0:00"),
        (1, 10, "", "", "", "", 4000, "0:00"),
        (
            91,
            1,
            "03023125014",
            "Praxis Dr. Lindner",
            "Faxempfang",
            "5",
            4200,
            "0:01",
        ),
        // From before the router was set to keep faxes.
        (90, 1, "02214710233", "", "Faxempfang", "5", 19000, "0:02"),
    ];
    if forgotten {
        calls.clear();
    }
    if fax {
        calls.insert(
            0,
            (
                7,
                1,
                "04066969118",
                "Marlene Vogt",
                "Faxempfang",
                "5",
                0,
                "0:01",
            ),
        );
    }
    for (id, caller) in (100..).zip(missed) {
        calls.insert(0, (id, 2, caller.as_str(), "", "", "", 0, "0:00"));
    }
    let items: String = calls
        .iter()
        .map(|(id, kind, number, name, device, port, minutes, duration)| {
            let sides = if *kind == 3 {
                format!("<Called>{number}</Called><Caller>SIP: 4711</Caller><CallerNumber>4711</CallerNumber>")
            } else {
                format!("<Caller>{number}</Caller><Called>SIP: 4711</Called><CalledNumber>4711</CalledNumber>")
            };
            let path = match (*port, *id) {
                ("40", _) => "/download.lua?path=/data/tam/rec/rec.0.003",
                ("5", 7) => "/download.lua?path=/data/faxbox/fax.pdf",
                _ => "",
            };
            format!(
                "<Call><Id>{id}</Id><Type>{kind}</Type>{sides}<Name>{name}</Name><Numbertype>sip</Numbertype>\
                 <Device>{device}</Device><Port>{port}</Port><Date>{}</Date><Duration>{duration}</Duration>\
                 <Count/><Path>{path}</Path></Call>",
                ago(*minutes)
            )
        })
        .collect();
    format!("<?xml version=\"1.0\"?><root><timestamp>1</timestamp>{items}</root>")
}

/// As the router names them.
pub const PHONES: [&str; 3] = ["DECT: Mobilteil 1", "DECT: Mobilteil 2", "FON1: Telefon"];

type Contact = (
    u32,
    u32,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// Phone book, id and entry.
pub type Entry = (u32, u32, String);

pub fn contacts() -> Vec<Entry> {
    let contacts: [Contact; 4] = [
        (0, 1, "Praxis Dr. Lindner", &[("work", "030 23125 014")]),
        (
            0,
            2,
            "Jonas Albrecht",
            &[("mobile", "+49 171 3920021"), ("home", "23125077")],
        ),
        (0, 3, "Alle (Rundruf)", &[("intern", "**9")]),
        (1, 4, "Marlene Vogt", &[("home", "040 66969-118")]),
    ];
    contacts
        .iter()
        .map(|(book, id, name, numbers)| {
            let numbers: String = numbers
                .iter()
                .map(|(kind, n)| format!("<number type=\"{kind}\" quickdial=\"\" vanity=\"\" prio=\"0\">{n}</number>"))
                .collect();
            let entry = format!(
                "<contact><category/><person><realName>{name}</realName><imageURL>/{id}.jpg</imageURL></person>\
                 <telephony><services/>{numbers}</telephony><uniqueid>{id}</uniqueid></contact>"
            );
            (*book, *id, entry)
        })
        .collect()
}

pub fn phonebook(entries: &[Entry], id: &str) -> Option<String> {
    let book: u32 = id.parse().ok()?;
    let items: String = entries
        .iter()
        .filter(|e| e.0 == book)
        .map(|e| e.2.as_str())
        .collect();
    Some(format!(
        "<?xml version=\"1.0\"?><phonebooks><phonebook name=\"Telefonbuch\">{items}</phonebook></phonebooks>"
    ))
}

pub const MACHINES: &str = "<List><TAMRunning>1</TAMRunning><Stick>0</Stick>\
    <Item><Index>0</Index><Display>1</Display><Enable>1</Enable><Name>Anrufbeantworter</Name></Item>\
    <Item><Index>1</Index><Display>0</Display><Enable>0</Enable><Name></Name></Item></List>";

/// Index and whether it is new, at the start.
pub const MESSAGES: [(u32, bool); 3] = [(3, true), (2, false), (1, false)];

pub fn messages(state: &[(u32, bool)]) -> String {
    let messages = [
        (3, "03023125014", "Praxis Dr. Lindner", 19, "0:01"),
        (2, "01713920021", "Jonas Albrecht", 2950, "0:02"),
        (1, "04066969118", "Marlene Vogt", 4300, "0:01"),
    ];
    let items: String = messages
        .iter()
        .filter_map(|m| Some((m, state.iter().find(|(i, _)| *i == m.0)?.1)))
        .map(|((index, number, name, minutes, duration), new)| {
            let new = u8::from(new);
            format!(
                "<Message><Index>{index}</Index><Tam>0</Tam><Called>4711</Called><Date>{}</Date>\
                 <Duration>{duration}</Duration><Inbook>1</Inbook><Name>{name}</Name><New>{new}</New>\
                 <Number>{number}</Number><Path>/download.lua?path=/data/tam/rec/rec.0.00{index}</Path></Message>",
                ago(*minutes)
            )
        })
        .collect();
    format!("<?xml version=\"1.0\"?><Root>{items}</Root>")
}

/// Only what is connected to the router itself.
pub const RADIO: &str = "<List><TotalAssociations>2</TotalAssociations>\
    <Item><AssociatedDeviceMACAddress>02:00:5e:10:00:21</AssociatedDeviceMACAddress>\
    <X_AVM-DE_SignalStrength>94</X_AVM-DE_SignalStrength><AssociatedDeviceChannel>36</AssociatedDeviceChannel></Item>\
    <Item><AssociatedDeviceMACAddress>02:00:5e:10:00:34</AssociatedDeviceMACAddress>\
    <X_AVM-DE_SignalStrength>51</X_AVM-DE_SignalStrength><AssociatedDeviceChannel>6</AssociatedDeviceChannel></Item></List>";

pub fn hosts(config: &crate::Config, joined: bool) -> String {
    // name, ip, mac, active, interface, port, speed, guest
    let hosts = [
        (
            "Notebook Küche",
            "192.168.178.21",
            "02:00:5E:10:00:21",
            1,
            "802.11",
            0,
            1921,
            0,
        ),
        (
            "Heimserver",
            "192.168.178.5",
            "02:00:5E:10:00:05",
            1,
            "Ethernet",
            1,
            2500,
            0,
        ),
        (
            "Handy Marlene",
            "192.168.179.34",
            "02:00:5E:10:00:34",
            1,
            "802.11",
            0,
            866,
            1,
        ),
        (
            "Arbeitszimmer-PC",
            "192.168.178.30",
            "02:00:5E:10:00:30",
            0,
            "",
            0,
            0,
            0,
        ),
        (
            "Tablet Ida",
            "192.168.178.36",
            "02:00:5E:10:00:36",
            1,
            "802.11",
            0,
            866,
            0,
        ),
        (
            "Repeater Flur",
            "192.168.178.2",
            "02:00:5E:10:00:02",
            1,
            "Ethernet",
            2,
            1000,
            0,
        ),
        (
            "Repeater Garten",
            "192.168.178.3",
            "02:00:5E:10:00:03",
            0,
            "",
            0,
            0,
            0,
        ),
        (
            "Handy Jonas",
            "192.168.178.40",
            "02:00:5E:10:00:40",
            1,
            "802.11",
            0,
            1200,
            0,
        ),
    ];
    let items: String = hosts
        .iter()
        .filter(|h| joined || h.0 != "Handy Jonas")
        .enumerate()
        .map(|(i, (name, ip, mac, active, interface, port, speed, guest))| {
            let name = crate::escape(config.names.get(*mac).map_or(*name, String::as_str));
            let blocked = config.blocked.contains(*ip);
            let access = if blocked { "denied" } else { "granted" };
            let own = u8::from(i == 0);
            let fixed = u8::from(name.starts_with("Repeater"));
            let update =
                u8::from(*mac == "02:00:5E:10:00:02" && !config.updated.contains(*mac));
            format!(
                "<Item><Index>{}</Index><IPAddress>{ip}</IPAddress><MACAddress>{mac}</MACAddress>\
                 <Active>{active}</Active><HostName>host-{i}</HostName><InterfaceType>{interface}</InterfaceType>\
                 <X_AVM-DE_Port>{port}</X_AVM-DE_Port><X_AVM-DE_Speed>{speed}</X_AVM-DE_Speed>\
                 <X_AVM-DE_Guest>{guest}</X_AVM-DE_Guest><X_AVM-DE_VPN>0</X_AVM-DE_VPN>\
                 <X_AVM-DE_RequestClient>{own}</X_AVM-DE_RequestClient>\
                 <X_AVM-DE_UpdateAvailable>{update}</X_AVM-DE_UpdateAvailable>\
                 <X_AVM-DE_WANAccess>{access}</X_AVM-DE_WANAccess>\
                 <X_AVM-DE_Disallow>{}</X_AVM-DE_Disallow>\
                 <X_AVM-DE_HostFilterEditHide>{fixed}</X_AVM-DE_HostFilterEditHide>\
                 <X_AVM-DE_FriendlyName>{name}</X_AVM-DE_FriendlyName></Item>",
                i + 1,
                u8::from(blocked)
            )
        })
        .collect();
    format!("<?xml version=\"1.0\"?><List>{items}</List>")
}

pub fn blocked(entries: &[(u32, String, String)]) -> String {
    let escape = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;");
    let items: String = entries
        .iter()
        .map(|(id, name, number)| {
            format!(
                "<contact><person><realName>{}</realName></person><telephony><number type=\"home\">{}</number>\
                 </telephony><uniqueid>{id}</uniqueid></contact>",
                escape(name),
                escape(number)
            )
        })
        .collect();
    format!("<phonebooks><phonebook name=\"Rufsperre\">{items}</phonebook></phonebooks>")
}

/// Six seconds of a soft two-tone signal, 8 kHz mono, 16 bit.
pub fn recording() -> Vec<u8> {
    const RATE: u32 = 8000;
    let samples: Vec<u8> = (0..RATE * 6)
        .flat_map(|i| {
            let second = f64::from(i) / f64::from(RATE);
            let tone = if (i / (RATE / 2)).is_multiple_of(2) {
                440.0
            } else {
                350.0
            };
            let value = (second * tone * std::f64::consts::TAU).sin() * 3000.0;
            (value as i16).to_le_bytes()
        })
        .collect();
    let size = samples.len() as u32;
    let mut file = Vec::with_capacity(samples.len() + 44);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + size).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    file.extend_from_slice(&RATE.to_le_bytes());
    file.extend_from_slice(&(RATE * 2).to_le_bytes());
    file.extend_from_slice(b"\x02\0\x10\0data");
    file.extend_from_slice(&size.to_le_bytes());
    file.extend_from_slice(&samples);
    file
}

/// The first answer is `base`, later ones go up and down around it.
pub fn rate(polls: &std::sync::Mutex<usize>, base: u64, shift: usize) -> String {
    const PERCENT: [u64; 12] = [100, 62, 71, 118, 140, 93, 55, 48, 83, 127, 109, 76];
    let mut polls = polls.lock().unwrap();
    *polls += 1;
    // Two values are asked for at a time.
    let at = (*polls - 1) / 2;
    let at = if at == 0 { 0 } else { at + shift };
    (base * PERCENT[at % PERCENT.len()] / 100).to_string()
}

/// A letter on one page.
pub fn fax() -> Vec<u8> {
    let lines = [
        (72, 760, 22, "Praxis Dr. Lindner"),
        (72, 738, 11, "Musterweg 12, 10115 Berlin"),
        (72, 640, 15, "Terminbest\\344tigung"),
        (72, 600, 12, "Guten Tag,"),
        (
            72,
            576,
            12,
            "wir best\\344tigen Ihren Termin am Dienstag, 12. Januar, um 9:30 Uhr.",
        ),
        (
            72,
            558,
            12,
            "Bitte bringen Sie Ihre Versichertenkarte und die letzten Befunde mit.",
        ),
        (
            72,
            534,
            12,
            "K\\366nnen Sie nicht kommen? Dann sagen Sie bis zum Vortag ab.",
        ),
        (72, 490, 12, "Freundliche Gr\\374\\337e"),
        (72, 472, 12, "Ihr Praxisteam"),
    ];
    let text: String = lines
        .iter()
        .map(|(x, y, size, line)| format!("BT /F1 {size} Tf {x} {y} Td ({line}) Tj ET\n"))
        .collect();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 5 0 R \
         /Resources << /Font << /F1 4 0 R >> >> >>"
            .to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{text}endstream", text.len()),
    ];
    let mut file = "%PDF-1.4\n".to_owned();
    let mut table = String::from("0000000000 65535 f \n");
    for (i, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", file.len());
        file += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
    }
    let start = file.len();
    file += &format!(
        "xref\n0 {0}\n{table}trailer\n<< /Size {0} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
        objects.len() + 1
    );
    file.into_bytes()
}

/// The devices as nodes, with the links between them on both ends.
pub fn mesh(joined: bool) -> String {
    // mac, name, role, model
    let mut nodes = vec![
        ("5e:10:00:01", "fritz.box", "master", "FRITZ!Box 0000"),
        (
            "5e:10:00:02",
            "Repeater Flur",
            "slave",
            "FRITZ!Repeater 0000",
        ),
        (
            "5e:10:00:03",
            "Repeater Garten",
            "slave",
            "FRITZ!Repeater 0000",
        ),
        ("5e:10:00:05", "Heimserver", "unknown", ""),
        ("5e:10:00:21", "Notebook", "unknown", ""),
        ("5e:10:00:34", "Handy", "unknown", ""),
        ("5e:10:00:36", "Tablet", "unknown", ""),
        ("5e:10:00:30", "Arbeitszimmer-PC", "unknown", ""),
    ];
    // interface, frequency, ends, level, kbit/s
    let mut links = vec![
        ("LAN:2", 0, (0, 1), 255, 1_000_000),
        ("LAN:1", 0, (0, 3), 255, 2_500_000),
        ("AP:5G:0", 5_180_000, (0, 4), -51, 1_921_000),
        ("AP_GUEST:2G:0", 2_437_000, (0, 5), -72, 866_000),
        ("AP:5G:0", 5_680_000, (1, 6), -62, 866_000),
    ];
    if joined {
        nodes.push(("5e:10:00:40", "Handy Jonas", "unknown", ""));
        links.push(("AP:6G:0", 5_975_000, (1, 8), -55, 1_200_000));
    }
    let nodes: Vec<String> = nodes
        .iter()
        .enumerate()
        .map(|(i, (mac, name, role, model))| {
            let interfaces: Vec<String> = links
                .iter()
                .filter(|l| l.2.0 == i || l.2.1 == i)
                .map(|(name, frequency, (a, b), level, rate)| {
                    let kind = if name.starts_with("LAN") { "LAN" } else { "WLAN" };
                    format!(
                        r#"{{"name":"{name}","type":"{kind}","current_channel_info":{{"primary_freq":{frequency}}},
                        "node_links":[{{"type":"{kind}","state":"CONNECTED","node_1_uid":"n-{a}","node_2_uid":"n-{b}",
                        "rx_rcpi":{level},"tx_rcpi":255,"cur_data_rate_rx":{rate},"cur_data_rate_tx":{rate}}}]}}"#
                    )
                })
                .collect();
            format!(
                r#"{{"uid":"n-{i}","device_friendly_name":null,"device_name":"{name}","device_model":"{model}",
                "device_firmware_version":"{}","device_mac_address":"02:00:{mac}","is_meshed":{},
                "mesh_role":"{role}","node_interfaces":[{}]}}"#,
                if model.is_empty() { "" } else { "000.08.54" },
                *role != "unknown",
                interfaces.join(",")
            )
        })
        .collect();
    format!(
        r#"{{"schema_version":"9.6","nodes":[{}]}}"#,
        nodes.join(",")
    )
}
