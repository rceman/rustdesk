#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

#[cfg(not(feature = "headless"))]
use librustdesk::*;

#[cfg(any(target_os = "android", target_os = "ios", feature = "flutter"))]
fn main() {
    if !common::global_init() {
        eprintln!("Global initialization failed.");
        return;
    }
    common::test_rendezvous_server();
    common::test_nat_type();
    common::global_clean();
}

#[cfg(all(
    not(any(target_os = "android", target_os = "ios")),
    not(feature = "flutter"),
    feature = "headless"
))]
fn main() {
    if let Some(args) = librustdesk::core_main::core_main() {
        let code = librustdesk::headless::run(&args);
        librustdesk::common::global_clean();
        std::process::exit(code);
    }
    librustdesk::common::global_clean();
}

#[cfg(not(any(
    target_os = "android",
    target_os = "ios",
    feature = "flutter",
    feature = "headless"
)))]
fn main() {
    #[cfg(all(windows, not(feature = "inline")))]
    unsafe {
        winapi::um::shellscalingapi::SetProcessDpiAwareness(2);
    }
    if let Some(args) = crate::core_main::core_main().as_mut() {
        ui::start(args);
    }
    common::global_clean();
}
