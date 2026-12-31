use ayn::clipboard::{HOLD, hold};
use ayn::config::{OPTIONS, Start, start};
use ayn::overlay::run;

fn keep_memory_private() {
    let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
        libc::setrlimit(libc::RLIMIT_CORE, &none);
    }
}

fn exit(code: i32) -> ! {
    unsafe { libc::_exit(code) }
}

fn main() {
    keep_memory_private();
    if std::env::args().nth(1).as_deref() == Some(HOLD) {
        exit(hold().is_err().into());
    }
    let config = match start(std::env::args().skip(1)) {
        Ok(Start::Open(config)) => config,
        Ok(Start::Help) => {
            println!("ayn: find any word on the screen\n");
            println!("usage: ayn [options]\n");
            println!("      --config FILE          read this file instead of ~/.config/ayn/config");
            println!("{OPTIONS}");
            println!("  -h, --help\n  -v, --version\n");
            println!("Each option can also be set in the config file, as name = value.");
            return;
        }
        Ok(Start::Version) => {
            println!("ayn {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Err(problem) => {
            eprintln!("ayn: {problem}");
            exit(2);
        }
    };
    for problem in &config.problems {
        eprintln!("ayn: {problem}");
    }
    let result = run(*config);
    if let Err(error) = &result {
        eprintln!("ayn: {error}");
    }
    exit(result.is_err().into())
}
