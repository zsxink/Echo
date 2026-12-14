//! Startup phase timing log tests (task 2.1).
//!
//! The timing line is a diagnostic fact: only the static phase name and the
//! elapsed milliseconds may appear, never a path or file content
//! (`docs/LOGGING.md` §2.1).

#[test]
fn startup_phase_timing_emits_phase_and_elapsed_only() {
    let guard = echo_core::logging::init_test_logger();

    super::log_startup_phase("assemble", std::time::Instant::now());

    let lines = guard.drain_json();
    assert_eq!(lines.len(), 1, "one line per phase: {lines:?}");
    let line = &lines[0];
    assert!(
        line.contains("\"phase\":\"assemble\""),
        "phase missing: {line}"
    );
    assert!(line.contains("\"elapsed_ms\":"), "elapsed missing: {line}");
    assert!(
        line.contains("startup phase timing"),
        "message missing: {line}"
    );
    assert!(!line.contains("\"path\""), "path field leaked: {line}");
    assert!(!line.contains("/Users/"), "absolute path leaked: {line}");
}
