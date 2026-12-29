use kyber_share::log;
use ps5_std_rt as _;

mod capture;

#[tokio::main(worker_threads = 4)]
async fn main() {
    match kyber_share::server::run(capture::run).await {
        Ok(()) => log("stopped"),
        Err(e) => log(&format!("stopped: {e}")),
    }
}
