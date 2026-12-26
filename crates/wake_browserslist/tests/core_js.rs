//! Golden sets from core-js-compat 3.52.0. Each digest covers the Chrome 69 bounded
//! sorted list of missing es.* module names joined with a single newline.
use sha2::{Digest, Sha256};
use wake_browserslist::{BrowserTarget, Targets};
#[test]
fn core_js_missing_module_sets() {
    for (name, version, count, expected) in [
        (
            "chrome",
            "70",
            105,
            "1e0fbd0c296f5637a270d6bbe94fab86802818fee3b5f167a83e4655b5d1b4f1",
        ),
        (
            "chrome",
            "110",
            73,
            "ed320bad83720440b16ea760bdc43963a985f1ad85289bc71e87e39cebae0738",
        ),
        (
            "chrome",
            "140",
            29,
            "71f519c8577ad4ef8464b6bdc87218220ed884310941698f2a17c6a16f5c4888",
        ),
        (
            "firefox",
            "115",
            65,
            "de999764fda98be39374e7d0c7d3e26e4aa9c9ad68fc655563d520f2635b07d9",
        ),
        (
            "safari",
            "16",
            68,
            "d76cfb42d8c9d28b3b4ccd959e3e1b97782d6e43f5d544b43c3412efd42f8b84",
        ),
        (
            "ios_saf",
            "15.2",
            83,
            "7a40c9fb6bc4b506cc340f2d79e4bcbedb1723295dbf9777d40e525c157f7f2e",
        ),
        (
            "node",
            "16.9",
            84,
            "af113fb2fed001351beb58eee0edc94b29effe3e782f478884faf1e284ff3812",
        ),
        (
            "node",
            "22",
            56,
            "d58945c809f1b53fa1def2e3161ae9935220d21b8a793cfe47399e52bdb504ee",
        ),
        (
            "edge",
            "120",
            61,
            "c67df1fa54fd634de83388fa06aea637aab47cb2d2ad3b85de915c19a6c520be",
        ),
        (
            "ie",
            "11",
            107,
            "3ebf7f09a1c6354755838a63cc3db94b2e26a3e5d0f1600fe02a774c094bcd27",
        ),
        (
            "samsung",
            "23",
            64,
            "1eacb4a1ae8556c78a5f4348fe3628fc3d65956676aab7ebbcf9f572f8becae6",
        ),
        (
            "and_chr",
            "120",
            61,
            "c67df1fa54fd634de83388fa06aea637aab47cb2d2ad3b85de915c19a6c520be",
        ),
        (
            "and_ff",
            "112",
            71,
            "298f7521a74eebb621e828ba59ed552e4099b1506e79dfa22ac14dde51fee080",
        ),
        (
            "op_mob",
            "80",
            61,
            "c67df1fa54fd634de83388fa06aea637aab47cb2d2ad3b85de915c19a6c520be",
        ),
        (
            "deno",
            "2",
            53,
            "16d5f83282d0c8747d98d34a452479f7d14414016b943b3a73390181cf4d9003",
        ),
        (
            "hermes",
            "250829098.0.0",
            73,
            "ec4e96c4c1a84856da0c4b4832b11335e29ebbbf77d450b325f1eb7a66e9cc2f",
        ),
        (
            "ie_mob",
            "11",
            107,
            "3ebf7f09a1c6354755838a63cc3db94b2e26a3e5d0f1600fe02a774c094bcd27",
        ),
        (
            "reactnative",
            "0.76",
            83,
            "724f1657f8a2f81ace393224379b262d64b83e719d685debc84ef1b92c712d82",
        ),
    ] {
        let env = Targets::new(vec![BrowserTarget::new(name, version)]);
        let missing = env.required_polyfills().iter().collect::<Vec<_>>();
        assert_eq!(missing.len(), count, "{name} {version}");
        let hash = Sha256::digest(missing.join("\n"));
        let expected = expected
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|hex| u8::from_str_radix(std::str::from_utf8(hex).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(hash.as_slice(), expected, "{name} {version}");
    }
}
