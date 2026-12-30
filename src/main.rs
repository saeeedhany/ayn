use glint::config::{OPTIONS, Start, start};
use glint::overlay::run;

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
    let config = match start(std::env::args().skip(1)) {
        Ok(Start::Open(config)) => config,
        Ok(Start::Help) => {
            println!("glint: find any word on the screen\n");
            println!("usage: glint [options]\n");
            println!("      --config FILE          read this file instead of ~/.config/glint/config");
            println!("{OPTIONS}");
            println!("  -h, --help\n  -v, --version\n");
            println!("Each option can also be set in the config file, as name = value.");
            return;
        }
        Ok(Start::Version) => {
            println!("glint {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Err(problem) => {
            eprintln!("glint: {problem}");
            exit(2);
        }
    };
    for problem in &config.problems {
        eprintln!("glint: {problem}");
    }
    let result = run(*config);
    if let Err(error) = &result {
        eprintln!("glint: {error}");
    }
    exit(result.is_err().into())
}
