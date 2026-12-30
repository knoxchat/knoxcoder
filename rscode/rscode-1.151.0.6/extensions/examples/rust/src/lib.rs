struct Example;

impl rscode_sdk::Commands for Example {
    fn invoke(index: u32) -> u32 {
        match index {
            0 => 42,
            #[cfg(feature = "test-budget")]
            2 => loop { core::hint::spin_loop() },
            _ => core::arch::wasm32::unreachable(),
        }
    }
}

rscode_sdk::export!(Example);
