use kyber_share::log;
use ps5_std_rt as _;
use std::ffi::{c_int, c_long};

mod capture;

const SYS_THR_SET_NAME: c_int = 464;

unsafe extern "C" {
    fn syscall(number: c_int, ...) -> c_int;
}

#[tokio::main(worker_threads = 4)]
async fn main() {
    // -1 names the whole process, which the ELF loader calls payload.elf.
    unsafe { syscall(SYS_THR_SET_NAME, -1 as c_long, c"kyber-share.elf".as_ptr()) };
    match kyber_share::server::run(capture::run).await {
        Ok(()) => log("stopped"),
        Err(e) => log(&format!("stopped: {e}")),
    }
}
