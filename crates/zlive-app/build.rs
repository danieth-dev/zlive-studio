#![allow(clippy::expect_used)]

fn main() {
    if cfg!(target_os = "windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/zlive.ico");
        res.set("ProductName", "ZLive Studio");
        res.set(
            "FileDescription",
            "ZLive Studio - Dual-Canvas Broadcast & Recording Suite",
        );
        res.compile().expect("failed to compile Windows icon/version resources");
    }
    println!("cargo:rerun-if-changed=../../assets/zlive.ico");
}
