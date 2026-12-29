//! Run at actual single-threaded process entry, before a test harness creates workers.
use std::process::Command;

const STAMP: &str = "GATEWAY_STATUS_REPORT_URL";
const ROLE: &str = "MERCURY_TEST_REPORT_PROCESS";

const TEST_NAME: &str = "status_report_environment";

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    // This harness must enter before libtest would start worker threads. Listing is
    // nevertheless a pure protocol operation: nextest discovers, then runs this one case.
    if args.iter().any(|arg| arg == "--list") {
        if !args.iter().any(|arg| arg == "--ignored") {
            println!("{TEST_NAME}: test");
        }
        return;
    }
    if args.iter().any(|arg| arg == "--ignored")
        || (args.iter().any(|arg| arg == "--exact") && !args.iter().any(|arg| arg == TEST_NAME))
    {
        return;
    }
    let exe = std::env::current_exe().unwrap();
    match std::env::var(ROLE).as_deref() {
        Ok("worker") => assert!(std::env::var_os(STAMP).is_none()),
        Ok(role @ ("gateway" | "desktop")) => {
            assert!(std::env::var_os(STAMP).is_some());
            // SAFETY: no threads have started in this fresh test process.
            unsafe { mercury_gateway::capture_report_environment(role == "gateway") };
            assert!(
                Command::new(exe)
                    .env(ROLE, "worker")
                    .status()
                    .unwrap()
                    .success()
            );
        }
        _ => {
            for role in ["gateway", "desktop"] {
                assert!(
                    Command::new(&exe)
                        .env(ROLE, role)
                        .env(STAMP, "https://receiver.invalid/status?t=fixture")
                        .status()
                        .unwrap()
                        .success()
                );
            }
        }
    }
}
