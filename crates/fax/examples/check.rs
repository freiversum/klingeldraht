//! Asks a router whether faxes can go through it. Makes no call.
#[tokio::main]
async fn main() {
    let host = std::env::args().nth(1).expect("the address of the router");
    println!(
        "{:?}",
        klingeldraht_fax::check(&host, klingeldraht_fax::CONTROLLER_PORT).await
    );
}
