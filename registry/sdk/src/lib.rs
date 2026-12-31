//! Implement Commands and export the implementation from a cdylib.
#![no_std]

wit_bindgen::generate!({
    pub_export_macro: true,
    default_bindings_module: "rscode_sdk",
});

pub use exports::rscode::extension::commands::Guest as Commands;
