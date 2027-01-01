//! Windows only: put the icon and version information into the .exe.
use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets/fancy_icon.png");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let png = fs::read("assets/fancy_icon.png").expect("assets/fancy_icon.png");
    // An .ico may carry a PNG as it is: 6 byte header, one 16 byte directory entry, the PNG.
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    let mut ico = vec![0, 0, 1, 0, 1, 0, width as u8, height as u8, 0, 0, 1, 0, 32, 0];
    ico.extend((png.len() as u32).to_le_bytes());
    ico.extend(22u32.to_le_bytes());
    ico.extend(&png);
    let path = PathBuf::from(env::var("OUT_DIR").unwrap()).join("fancy.ico");
    fs::write(&path, ico).expect("write icon");

    let mut res = winresource::WindowsResource::new();
    res.set_icon(path.to_str().unwrap());
    res.set("ProductName", "Fancy Terminal");
    res.set("FileDescription", "Fancy Terminal");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") && !cfg!(windows) {
        res.set_windres_path("x86_64-w64-mingw32-windres");
        res.set_ar_path("x86_64-w64-mingw32-ar");
    }
    if let Err(e) = res.compile() {
        println!("cargo:warning=no icon in the exe: {e}");
    }
}
