fn main() {
    println!("cargo:rerun-if-changed=assets/app/tern.rc");
    println!("cargo:rerun-if-changed=assets/app/tern.ico");
    #[cfg(windows)]
    embed_resource::compile("assets/app/tern.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("embedding the icon");
}
