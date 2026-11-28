//! Classes whose code carries stack maps load and run as they did before
//! the virtual machine kept the maps: one map of either kind, two maps, and
//! bytes that are no map at all. The interpreter does not read them.

mod support;

use std::sync::Arc;

use fastemu_jvm::{Throw, Vm, VmConfig};
use support::{ClassBuilder, STATIC};

/// `return 1 == 0 ? 9 : 7;` with a branch, so a map has a frame to give.
#[rustfmt::skip]
const CODE: [u8; 10] = [
    0x04,             // iconst_1
    0x99, 0x00, 0x06, // ifeq 7
    0x10, 7,          // bipush 7
    0xac,             // ireturn
    0x10, 9,          // 7: bipush 9
    0xac,             // ireturn
];

/// One `same_frame` at offset 7.
const TABLE: [u8; 3] = [0, 1, 7];
/// One frame at offset 7 with no locals and no stack.
const CLDC: [u8; 8] = [0, 1, 0, 7, 0, 0, 0, 0];

/// The attributes of a method's code: a name and a body each.
type Attrs<'a> = &'a [(&'a str, &'a [u8])];

fn class() -> Vec<u8> {
    let mut c = ClassBuilder::new("Maps", "java/lang/Object", 50, 0);
    let methods: [(&str, Attrs<'_>); 6] = [
        ("none", &[]),
        ("table", &[("StackMapTable", &TABLE)]),
        ("cldc", &[("StackMap", &CLDC)]),
        (
            "twoTables",
            &[("StackMapTable", &TABLE), ("StackMapTable", &TABLE)],
        ),
        ("both", &[("StackMap", &CLDC), ("StackMapTable", &TABLE)]),
        // A full frame cut off after its type.
        ("garbage", &[("StackMapTable", &[0, 1, 0xff])]),
    ];
    for (name, attrs) in methods {
        c.method_with(STATIC, name, "()I", 1, 0, &CODE, &[], attrs);
    }
    c.build()
}

#[test]
fn methods_with_any_maps_run_as_before() {
    let source = support::source(&[("Maps", class())]);
    let vm = Vm::new(VmConfig::default(), Arc::new(source), Vec::new());
    for name in ["none", "table", "cldc", "twoTables", "both", "garbage"] {
        let got = vm.attach("test", |ctx| {
            match ctx.call_static("Maps", name, "()I", &[]) {
                Ok(v) => Ok(v.int()),
                Err(Throw::Exception(e)) => Err(ctx.describe_exception(e)),
                Err(Throw::Stop) => Err("stopped".to_owned()),
            }
        });
        assert_eq!(got, Ok(7), "{name}");
    }
}
