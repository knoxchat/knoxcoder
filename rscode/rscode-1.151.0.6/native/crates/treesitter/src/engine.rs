//! The wasm side of tree-sitter: one wasmtime engine for the process, created on first use, with its compiled
//! modules cached on disk; grammars load into it, and every parser gets a store of its own, kept for the next parse
//! of any tree once its parse is done.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};

use tree_sitter::wasmtime::{Cache, CacheConfig, Config, Engine};
use tree_sitter::{Language, LanguageError, Parser, QueryError, WasmError, WasmStore};

static MODULE_CACHE_DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
static ENGINE: OnceLock<Engine> = OnceLock::new();
/// Upstream's parsers share one wasm instance; here each has a store of about 1.4 MB that takes 0.5 ms to make
/// (5.5 ms without the module cache), so the trees share parsers instead of holding one each.
static IDLE_PARSERS: Mutex<Vec<Parser>> = Mutex::new(Vec::new());
/// More than the parses that run at once, which a background thread each runs.
const MAX_IDLE_PARSERS: usize = 4;

#[derive(Debug)]
pub enum Error {
    Wasm(WasmError),
    Language(LanguageError),
    Query(QueryError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Wasm(error) => write!(f, "{error}"),
            Error::Language(error) => write!(f, "{error}"),
            Error::Query(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<WasmError> for Error {
    fn from(error: WasmError) -> Self {
        Error::Wasm(error)
    }
}

impl From<LanguageError> for Error {
    fn from(error: LanguageError) -> Self {
        Error::Language(error)
    }
}

impl From<QueryError> for Error {
    fn from(error: QueryError) -> Self {
        Error::Query(error)
    }
}

/// Where the engine keeps compiled modules. Takes effect only before the engine exists; returns whether it did.
pub fn set_module_cache_directory(directory: PathBuf) -> bool {
    ENGINE.get().is_none() && MODULE_CACHE_DIRECTORY.set(directory).is_ok()
}

/// The process's engine. Without a cache directory, or when the cache cannot start, it compiles every time.
pub fn engine() -> &'static Engine {
    ENGINE.get_or_init(|| {
        let cache = MODULE_CACHE_DIRECTORY.get().and_then(|directory| {
            let mut cache_config = CacheConfig::new();
            cache_config.with_directory(directory);
            Cache::new(cache_config)
                .inspect_err(|error| eprintln!("[tree-sitter] module cache: {error}"))
                .ok()
        });
        let mut config = Config::new();
        config.cache(cache);
        Engine::new(&config).unwrap_or_else(|error| {
            eprintln!("[tree-sitter] engine: {error}");
            Engine::default()
        })
    })
}

/// Compiles a grammar's wasm module (a tree-sitter CLI build, with its `dylink.0` section) into a language.
/// The language is not tied to the store that loaded it: every parser instantiates it in its own store.
pub fn load_language(name: &str, wasm: &[u8]) -> Result<Language, Error> {
    let mut store = WasmStore::new(engine())?;
    Ok(store.load_language(name, wasm)?)
}

/// A parser of `language` with a wasm store of its own, an idle one when there is one; `release_parser` keeps it
/// for the next parse.
pub(crate) fn take_parser(language: &Language) -> Result<Parser, Error> {
    let idle = IDLE_PARSERS.lock().unwrap_or_else(PoisonError::into_inner).pop();
    let mut parser = match idle {
        Some(parser) => parser,
        None => {
            let mut parser = Parser::new();
            parser.set_wasm_store(WasmStore::new(engine())?)?;
            parser
        }
    };
    parser.set_language(language)?;
    Ok(parser)
}

/// A parser done with its parse, its state cleared for the next one.
pub(crate) fn release_parser(mut parser: Parser) {
    parser.reset();
    let mut idle = IDLE_PARSERS.lock().unwrap_or_else(PoisonError::into_inner);
    if idle.len() < MAX_IDLE_PARSERS {
        idle.push(parser);
    }
}
