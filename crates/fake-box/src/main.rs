use fake_box::{FakeBox, PASSWORD};
use tokio::io::{AsyncBufReadExt, BufReader, stdin};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // An offset for the ports, so two of them can run side by side.
    let offset: u16 = std::env::args()
        .nth(1)
        .map_or(0, |a| a.parse().expect("a number"));
    let fake = FakeBox::start_on(
        49100 + offset,
        49543 + offset,
        11012 + offset,
        15031 + offset,
        15060 + offset,
        8,
    )
    .await?;
    fake.require_confirmation();
    println!(
        "Pretend router on 127.0.0.1, HTTP {}, HTTPS {}, call monitor {}",
        fake.http_port, fake.https_port, fake.monitor_port
    );
    println!("Log in as jonas with {PASSWORD}");
    println!(
        "Enter a number to let it ring, \"take\" or \"machine\" to answer, \"fax\" for a new fax, \"join\" for a new device, \"pick up\" and \"answer\" for a number that was dialled, \"confirm\" for the button on the router, \"end talk\" and \"end last\" to hang up at the other end, \"missed\" and a number for a call nobody heard, \"forget\" to delete the list of calls, \"pause\" and \"resume\" for a router that does not answer, \"offline\", \"online\" and \"traffic\" for the internet, \"link\", \"no link\" and \"unlink\" for PhoneBlock, an empty line to hang up. \"quit\" or Ctrl+D ends."
    );
    let mut lines = BufReader::new(stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let told = match line.trim() {
            "" => fake.hang_up(),
            "fax" => fake.receive_fax(),
            "join" => {
                fake.join();
                0
            }
            "take" => fake.take(10),
            "pick up" => fake.pick_up(),
            "answer" => fake.answer(),
            "name" => {
                fake.set_name("beispiel.example.net");
                0
            }
            "no name" => {
                fake.set_name("");
                0
            }
            "confirm" => {
                fake.confirm();
                0
            }
            "link" | "no link" => {
                fake.decide_link(line.trim() == "link");
                0
            }
            "unlink" => {
                fake.unlink();
                0
            }
            // What PhoneBlock knows by now.
            "told" => {
                println!("told {:?} {:?}", fake.asked(), fake.reports());
                0
            }
            "holds" => {
                println!("holds {} {}", fake.held(), fake.joined());
                0
            }
            "end last" => {
                fake.end_last();
                0
            }
            "no join" | "join works" => {
                fake.set_joining(if line.trim() == "no join" {
                    fake_box::sip::Joining::Refused
                } else {
                    fake_box::sip::Joining::Works
                });
                0
            }
            "end talk" => {
                fake.end_talk();
                0
            }
            "end" => fake.hang_up_dialled(),
            text if text.starts_with("missed ") => {
                fake.miss(&text[7..]);
                0
            }
            "offline" | "online" => {
                fake.set_online(line.trim() == "online");
                0
            }
            "traffic" => {
                fake.add_traffic(3_000_000_000);
                0
            }
            "pause" | "resume" => {
                fake.pause(line.trim() == "pause");
                0
            }
            "quit" => return Ok(()),
            "forget" => {
                fake.forget();
                0
            }
            "machine" => fake.take(40),
            number => fake.ring(number.trim_start_matches("anonymous")),
        };
        println!("{told} listening");
    }
    Ok(())
}
