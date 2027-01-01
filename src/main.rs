use ayn::clipboard::{HOLD, HOLD_WAYLAND, hold};
use ayn::config::{OPTIONS, Start, start};
use ayn::overlay::{request_shutdown, run};

extern "C" fn handle_shutdown(_: libc::c_int) {
    request_shutdown();
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        let mut act: libc::sigaction = std::mem::zeroed();
        act.sa_sigaction = handle_shutdown as *const () as usize;
        // Omit SA_RESTART so blocking poll/dispatch wakes up promptly to drop and zeroize buffers.
        act.sa_flags = 0;
        libc::sigemptyset(&mut act.sa_mask);
        libc::sigaction(libc::SIGINT, &act, std::ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &act, std::ptr::null_mut());
    }
}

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
    install_signal_handlers();
    match std::env::args().nth(1).as_deref() {
        Some(HOLD) => exit(hold().is_err().into()),
        #[cfg(feature = "wayland")]
        Some(HOLD_WAYLAND) => exit(ayn::clipboard::wayland::hold().is_err().into()),
        #[cfg(not(feature = "wayland"))]
        Some(HOLD_WAYLAND) => exit(1),
        _ => {}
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
