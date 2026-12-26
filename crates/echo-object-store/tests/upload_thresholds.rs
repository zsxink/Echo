//! Task 4.9 explicit integration acceptance for upload thresholds, part
//! sizes, weak-network retries, source changes, the 32 MiB buffer budget and
//! whole-track resume. The default workspace suite only checks the policy
//! constants; all real requests are behind `#[ignore]`.
#[path = "upload_thresholds/harness.rs"]
mod harness;
#[path = "upload_thresholds/measure.rs"]
mod measure;
#[path = "upload_thresholds/proxy.rs"]
mod proxy;
#[path = "upload_thresholds/resilience.rs"]
mod resilience;
#[path = "upload_thresholds/thresholds.rs"]
mod thresholds;

#[global_allocator]
static GLOBAL: measure::CountingAllocator = measure::CountingAllocator;

#[test]
fn default_policy_stays_within_32_mib_budget() {
    thresholds::default_matches_budget_policy();
}

#[test]
#[ignore = "requires explicit isolated RustFS test credentials"]
fn upload_thresholds_against_isolated_rustfs() {
    let mut harness = harness::Harness::connect();
    thresholds::default_matches_budget_policy();
    let mut rows = Vec::new();
    println!("Echo upload threshold acceptance (isolated RustFS, random prefix)");
    measure::print_header();
    thresholds::threshold_matrix(&harness, &mut rows);
    thresholds::buffer_boundary(&harness, &mut rows);
    thresholds::part_size_matrix(&harness, &mut rows);
    thresholds::invalid_policies_are_rejected(&harness);
    resilience::interruption_and_resume(&harness, &mut rows);
    resilience::proxy_lost_response_cases(&harness, &mut rows);
    resilience::source_change_cases(&harness, &mut rows);
    resilience::whole_track_resume(&harness, &mut rows);
    harness.finish();
    println!(
        "summary: {} scenarios recorded; isolated prefix cleaned with zero residual objects/uploads",
        rows.len()
    );
}
