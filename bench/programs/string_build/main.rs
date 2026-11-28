use std::fmt::Write;

fn main() {
    let labels = ["ready", "café", "busy", "東京"];
    let mut report = String::new();
    for row in 0..250000 {
        write!(report, "{row}").unwrap();
        report.push_str(": ");
        report.push_str(labels[row % 4]);
        report.push('\n');
    }
    let checksum: u64 = report
        .bytes()
        .enumerate()
        .map(|(i, byte)| (i as u64 % 251 + 1) * u64::from(byte))
        .sum();
    println!("{} {checksum}", report.len());
}
