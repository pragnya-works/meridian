//! Meridian workspace crate.

/// A portrait PDF with a red mark on page one and a rotated page two with a blue mark.
pub fn two_page_pdf() -> Vec<u8> {
    use std::io::Write;
    let first = "1 0 0 rg 20 130 100 50 re f\n";
    let second = "0 0 1 rg 50 20 100 50 re f\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 150 200] /Contents 5 0 R >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 150] /Rotate 90 /Contents 6 0 R >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{first}endstream", first.len()),
        format!("<< /Length {} >>\nstream\n{second}endstream", second.len()),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let offsets = objects
        .iter()
        .enumerate()
        .map(|(i, object)| {
            let offset = out.len();
            writeln!(out, "{} 0 obj\n{object}\nendobj", i + 1).unwrap();
            offset
        })
        .collect::<Vec<_>>();
    let xref = out.len();
    writeln!(out, "xref\n0 {}\n0000000000 65535 f ", offsets.len() + 1).unwrap();
    for offset in offsets {
        writeln!(out, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Root 1 0 R /Size {} >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();
    out
}

/// The `main` of a `harness = false` test binary that is also the agent its
/// one test starts: with `agent_variable` set it runs `agent`, whose stdout
/// must carry nothing else, and otherwise `test`.
pub fn agent_or_test(name: &str, agent_variable: &str, agent: fn(), test: fn()) {
    use std::io::Write;
    // Answers nextest's libtest-compatible list call without running anything.
    if std::env::args().any(|arg| arg == "--list") {
        if !std::env::args().any(|arg| arg == "--ignored") {
            // A closed pipe only loses the listing, which the runner reports.
            writeln!(std::io::stdout(), "{name}: test").ok();
        }
        return;
    }
    if std::env::var_os(agent_variable).is_some() {
        agent();
        return;
    }
    test();
    writeln!(std::io::stdout(), "test {name} ... ok").ok();
}
