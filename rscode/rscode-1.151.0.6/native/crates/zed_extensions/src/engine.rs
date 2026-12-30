//! The engine Zed extensions run on, created on first use, with its compiled components cached on disk. It is not
//! the grammars' engine (`treesitter::engine`): epoch interruption is a setting of the whole engine, and the stores
//! tree-sitter's C API makes never set a deadline, so they would trap at the first tick.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use wasmtime::{Cache, CacheConfig, Config, Engine};

/// How often the epoch advances: the granularity of the time limit and of stopping a running call.
pub(crate) const TICK: Duration = Duration::from_millis(500);

static CACHE_DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
static ENGINE: OnceLock<Engine> = OnceLock::new();

/// Where compiled components are kept. Takes effect only before the engine exists; returns whether it did.
pub fn set_cache_directory(directory: PathBuf) -> bool {
    ENGINE.get().is_none() && CACHE_DIRECTORY.set(directory).is_ok()
}

pub(crate) fn engine() -> &'static Engine {
    ENGINE.get_or_init(|| {
        let mut config = Config::new();
        config.wasm_component_model(true).epoch_interruption(true);
        config.cache(CACHE_DIRECTORY.get().and_then(|directory| {
            let mut cache_config = CacheConfig::new();
            cache_config.with_directory(directory);
            Cache::new(cache_config).ok()
        }));
        let engine = Engine::new(&config).expect("the engine's configuration is valid");
        let ticking = engine.clone();
        std::thread::Builder::new()
            .name("zed-extensions-epoch".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(TICK);
                    ticking.increment_epoch();
                }
            })
            .expect("spawning the epoch thread");
        engine
    })
}

/// The `zed:api-version` custom section of an `extension.wasm` component (three big-endian `u16`s), searched in the
/// component and the core modules inside it.
pub fn api_version(wasm: &[u8]) -> Option<(u16, u16, u16)> {
    let data = custom_section(wasm, "zed:api-version")?;
    let part = |index: usize| Some(u16::from_be_bytes([*data.get(index * 2)?, *data.get(index * 2 + 1)?]));
    (data.len() == 6).then_some(())?;
    Some((part(0)?, part(1)?, part(2)?))
}

const COMPONENT_LAYER: [u8; 4] = [0x0d, 0x00, 0x01, 0x00];
const CORE_MODULE_SECTION: u8 = 1;
const CUSTOM_SECTION: u8 = 0;
const NESTED_COMPONENT_SECTION: u8 = 4;

fn custom_section<'a>(wasm: &'a [u8], wanted: &str) -> Option<&'a [u8]> {
    if wasm.get(..4)? != b"\0asm" {
        return None;
    }
    let is_component = wasm.get(4..8)? == COMPONENT_LAYER;
    let mut rest = &wasm[8..];
    while !rest.is_empty() {
        let id = rest[0];
        let (size, read) = leb128(&rest[1..])?;
        let start = 1 + read;
        let payload = rest.get(start..start.checked_add(size)?)?;
        rest = &rest[start + size..];
        if id == CUSTOM_SECTION {
            let (name_length, read) = leb128(payload)?;
            let name = payload.get(read..read + name_length)?;
            if name == wanted.as_bytes() {
                return Some(&payload[read + name_length..]);
            }
        } else if is_component
            && (id == CORE_MODULE_SECTION || id == NESTED_COMPONENT_SECTION)
            && let Some(found) = custom_section(payload, wanted)
        {
            return Some(found);
        }
    }
    None
}

fn leb128(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut value: usize = 0;
    for (index, byte) in bytes.iter().enumerate().take(5) {
        value |= usize::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }
    None
}
