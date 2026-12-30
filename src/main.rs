use std::process::ExitCode;

use glint::overlay::run;
use glint::reader::ReaderConfig;

fn keep_memory_private() {
    let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
        libc::setrlimit(libc::RLIMIT_CORE, &none);
    }
}

fn main() -> ExitCode {
    keep_memory_private();
    match run(ReaderConfig::default()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("glint: {error}");
            ExitCode::FAILURE
        }
    }
}
