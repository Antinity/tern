#[path = "../build.rs"]
#[allow(dead_code)]
mod tern;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../build.rs");
    println!("cargo:rerun-if-changed=setup.manifest");
    // It runs from the downloads folder, where a DLL with the name of one of Windows' own may lie in wait:
    // those are only taken from Windows.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    #[cfg(windows)]
    {
        let manifest = std::path::absolute("setup.manifest").expect("the manifest").display().to_string().replace('\\', "/");
        tern::embed("../assets/app/tern.ico", "tern-setup.exe", "Tern Setup", &format!("1 24 \"{manifest}\""));
    }
}
