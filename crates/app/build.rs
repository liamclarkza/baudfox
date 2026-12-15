//! Puts the icon in the program on Windows. Everything else that Windows wants to know is in gpui's manifest.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some()
        && let Err(error) =
            embed_resource::compile("../../packaging/windows/baudfox.rc", embed_resource::NONE).manifest_optional()
    {
        println!("cargo:warning=the program has no icon: {error}");
    }
}
