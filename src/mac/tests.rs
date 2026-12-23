use super::*;
use std::{thread, time::Duration};
#[test]
#[ignore = "reads this Mac's local hardware counters"]
fn live() {
    let mut monitor = Monitor::default();
    monitor.sample(json!([]));
    thread::sleep(Duration::from_millis(500));
    let status = monitor.sample(json!([]));
    let sys = &status["system"];
    let net = &sys["network"];
    assert_eq!(net["internet"]["check_enabled"], false);
    assert_eq!(net["internet"]["state"], "not_checked");
    println!(
        "cores={} gpu={} nvme={} temps={} fans={} rx_bytes={} tx_bytes={}",
        sys["cpu"]["cores_percent"].as_array().unwrap().len(),
        sys["gpu"].is_object(),
        sys["drives"].as_array().map_or(0, Vec::len),
        sys["sensors"]["temperatures"]
            .as_array()
            .map_or(0, Vec::len),
        sys["sensors"]["fans"].as_array().map_or(0, Vec::len),
        net["received_since_boot_bytes"],
        net["sent_since_boot_bytes"]
    );
    assert!(sys["cpu"]["usage_percent"].is_number());
    assert!(sys["memory"]["used_bytes"].is_number());
    assert!(sys["disk"]["total_bytes"].is_number());
    assert!(sys["network"]["download_bytes_per_second"].is_number());
}

#[test]
fn math() {
    assert_eq!(rates(Some([1, 2]), Some([3, 8]), 0.5), Some([4., 12.]));
    assert!(rates(Some([1, 2]), Some([0, 8]), 1.).is_none());
    assert!(rates(Some([1, 2]), Some([3, 8]), 0.1).is_none());
    assert_eq!(
        cpu_delta(&[0; 4], &[10, 20, 50, 20]),
        Some([50., 30., 20., 50.])
    );
    assert_eq!(cpu_delta(&[4; 4], &[4; 4]), None);
    assert_eq!(cpu_delta(&[4; 4], &[10, 20, 2, 4]), None);
    assert_eq!(pressure(Some(15), Some(1)), "warning");
    assert_eq!(pressure(Some(55), Some(4)), "critical");
    assert_eq!(pressure(Some(55), Some(2)), "normal");
    assert_eq!(level(Some(90.), 70., 90.), "critical");
    assert_eq!(level(Some(90.), 90., 95.), "warning");
    assert_eq!(clean("  카카오톡\n\u{202e}\u{200b}"), "카카오톡");
    assert_eq!(clean(&"x".repeat(100)).chars().count(), 64);
}

#[test]
fn cumulative_traffic() {
    let table="en0 1500 <Link#2> address 12 0 4294967310 11 0 8589934596 0\nen1 1500 <Link#9> 10 0 5 10 0 1 0\nutun0 1500 <Link#1> 1 0 4294967300 1 0 4294967300 0\nen7* 1500 <Link#4> 1 0 4294967300 1 0 4294967300 0";
    assert_eq!(high_bytes([19, 5], table), [1 << 32, 2 << 32]);
    assert_eq!(high_bytes([4294967315, 8589934597], table), [0, 0]);
    assert_eq!(high_bytes([123, 456], ""), [0, 0]);
}
