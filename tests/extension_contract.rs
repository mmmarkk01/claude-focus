//! The binary and the GNOME extension are updated separately and meet over D-Bus.
//! The other tests run the binary against the stand-in extension in `common`; this
//! checks that the real one offers the same, so that a change on one side only
//! doesn't go unnoticed.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::EXTENSION_PATH;
use zbus::{block_on, connection};

const EXTENSION_JS: &str = include_str!("../extension/extension.js");
const INTERFACE: &str = r#"<interface name="org.gnome.Shell.Extensions.FocusByPid">"#;

/// The value of the attribute `name` in an XML tag.
fn attribute<'a>(tag: &'a str, name: &str) -> &'a str {
    let value = tag.split_once(&format!(" {name}=\"")).expect(name).1;
    value.split_once('"').expect("a closing quote").0
}

/// The methods of our interface in introspection `xml`, each with the direction
/// and type of its arguments. Their names don't matter on the bus.
fn methods(xml: &str) -> BTreeMap<String, Vec<String>> {
    let ours = xml.split_once(INTERFACE).expect("our interface").1;
    let ours = ours.split_once("</interface>").expect("its end").0;
    ours.split("<method")
        .skip(1)
        .map(|method| {
            let args = method.split("<arg").skip(1);
            let args = args.map(|arg| {
                let (direction, kind) = (attribute(arg, "direction"), attribute(arg, "type"));
                format!("{direction} {kind}")
            });
            (attribute(method, "name").to_string(), args.collect())
        })
        .collect()
}

/// The introspection XML of the stand-in.
fn stand_in() -> String {
    // Only the name is used, for the address.
    let name = format!("cf-contract-{}", std::process::id());
    let dir = Path::new(&name);
    common::with_extension(dir, || (true, false));
    block_on(async {
        let bus = connection::Builder::address(common::address(dir).as_str())
            .build()
            .await
            .expect("connect to the bus");
        let introspectable = Some("org.freedesktop.DBus.Introspectable");
        bus.call_method(
            None::<&str>,
            EXTENSION_PATH,
            introspectable,
            "Introspect",
            &(),
        )
        .await
        .expect("introspect the stand-in")
        .body()
        .deserialize()
        .expect("XML")
    })
}

#[test]
fn the_extension_offers_what_the_binary_calls() {
    let real = methods(EXTENSION_JS);
    let stand_in = methods(&stand_in());
    assert_eq!(stand_in.len(), 3, "{stand_in:?}");
    for (method, args) in &stand_in {
        assert_eq!(real.get(method), Some(args), "{method}");
    }
    assert!(
        EXTENSION_JS.contains(&format!("'{EXTENSION_PATH}'")),
        "the extension isn't at {EXTENSION_PATH}"
    );
}
