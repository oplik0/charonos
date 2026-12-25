use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=CDC_BADGE_OS");
    println!("cargo:rerun-if-changed=src/shim.cpp");
    println!("cargo:rerun-if-changed=src/vcard_shim.cpp");
    let stock = PathBuf::from(
        std::env::var_os("CDC_BADGE_OS")
            .expect("CDC_BADGE_OS must point to a cdc-badge-os checkout; `nix develop` sets it"),
    );
    let components = stock.join("components");
    let link_test = stock.join("test/host/test_msg_transfer_link");
    let shims = stock.join("test/host/fakes/shims");

    let build = |name: &str, first: &PathBuf, files: &[PathBuf]| {
        let mut b = cc::Build::new();
        b.cpp(true).std("gnu++17").warnings(false).include(first);
        for c in ["cdc_msg", "cdc_core", "cdc_hal", "cdc_log", "mod_vcard"] {
            b.include(components.join(c).join("include"));
        }
        b.include(&shims).include(&components).files(files).compile(name);
    };
    build(
        "stock_transfer",
        &link_test,
        &[
            "src/shim.cpp".into(),
            link_test.join("beacon_manager.cpp"),
            link_test.join("beacon_search.cpp"),
            link_test.join("message_handler_registry.cpp"),
            components.join("cdc_hal/src/BleAdvParser.cpp"),
        ],
    );
    build("stock_vcard", &stock.join("test/host/test_vcard_store"), &["src/vcard_shim.cpp".into()]);
}
