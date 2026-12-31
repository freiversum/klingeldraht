//! Only the printer, for trying it with `lp` or `ipptool`.
use klingeldraht_fax::printer;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let port = std::env::args()
        .nth(1)
        .map_or(printer::PORT, |p| p.parse().expect("a port"));
    let (sender, mut jobs) = tokio::sync::mpsc::channel(4);
    let listener = printer::listen(port).await?;
    println!("{}", printer::address(port));
    let folder = std::env::temp_dir().join("klingeldraht-printer");
    tokio::spawn(printer::serve(listener, folder, sender));
    while let Some(job) = jobs.recv().await {
        println!("{job:?}");
    }
    Ok(())
}
