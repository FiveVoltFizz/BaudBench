//! Build script of every program: gives the Windows .exe the BaudBench icon, and the name
//! and version that Explorer and Task Manager show.

fn main() {
    println!("cargo::rerun-if-changed=../windows-exe.rs");
    println!("cargo::rerun-if-changed=../desktop-app/icon/out/BaudBench.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let (program, title) = match std::env::var("CARGO_PKG_NAME").unwrap().as_str() {
        "baudbench" => ("baudbench", "BaudBench"),
        "bbench-ingest" => ("bbench", "BaudBench command line"),
        "bbench-probe-sigrok" => ("bbench-probe-sigrok", "BaudBench sigrok helper"),
        other => panic!("{other} has no title yet"),
    };
    let mut r = winresource::WindowsResource::new();
    r.set_icon("../desktop-app/icon/out/BaudBench.ico");
    r.set("ProductName", "BaudBench").set("FileDescription", title).set("OriginalFilename", &format!("{program}.exe"));
    // For this program alone: the app also links the library in bbench-ingest.
    r.compile_for(program).expect("the Windows SDK has the resource compiler rc.exe");
}
