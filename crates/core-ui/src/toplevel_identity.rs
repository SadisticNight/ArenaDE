#![forbid(unsafe_code)]

//! Private labwc bridge. Rust backend descriptors avoid C FFI interface tables.
use wayland_backend::protocol::{AllowNull, ArgumentType, Interface, MessageDesc};
use wayland_client;

mod __interfaces {
    use super::*;
    pub static ARENADE_TOPLEVEL_IDENTITY_MANAGER_V1_INTERFACE: Interface = Interface {
        name: "arenade_toplevel_identity_manager_v1",
        version: 1,
        requests: &[
            MessageDesc {
                name: "destroy",
                signature: &[],
                since: 1,
                is_destructor: true,
                child_interface: None,
                arg_interfaces: &[],
            },
            MessageDesc {
                name: "identify",
                signature: &[ArgumentType::Uint, ArgumentType::Uint],
                since: 1,
                is_destructor: false,
                child_interface: None,
                arg_interfaces: &[],
            },
        ],
        events: &[MessageDesc {
            name: "identifier",
            signature: &[ArgumentType::Uint, ArgumentType::Str(AllowNull::No)],
            since: 1,
            is_destructor: false,
            child_interface: None,
            arg_interfaces: &[],
        }],
        c_ptr: None,
    };
}
use __interfaces::*;
wayland_scanner::generate_client_code!("../../dist/labwc/arenade-toplevel-identity-v1.xml");
