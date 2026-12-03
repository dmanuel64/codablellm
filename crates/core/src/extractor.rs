use std::{
    fs, io,
    num::NonZero,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use derive_more::Debug;
use globwalk::{DirEntry, GlobError, GlobWalkerBuilder, WalkError};
use rayon::{ThreadPoolBuilder, prelude::*};
use thiserror::Error;

#[cfg(feature = "c")]
use crate::source::C;
use crate::{
    run_with_thread_pool,
    source::{self, ParseOptions},
};

pub static DEFAULT_LOADERS: LazyLock<RwLock<Vec<Loader>>> = LazyLock::new(|| {
    RwLock::new(vec![
        #[cfg(feature = "c")]
        Loader::new::<C>(),
    ])
});

pub type LoaderFn = dyn Fn(&Path) -> Option<Result<source::CodeFile, LoaderError>> + Send + Sync;

#[derive(Debug, Clone, Default)]
pub struct LoaderOptions {
    pub parse: ParseOptions,
}

#[derive(Debug, Clone)]
pub struct Loader {
    language: &'static str,
    extensions: &'static [&'static str],
    #[debug(skip)]
    inner: Arc<LoaderFn>,
    pub options: LoaderOptions,
}

impl Loader {
    pub fn new<L: source::Language>() -> Self {
        Self::new_with_options::<L>(LoaderOptions::default())
    }

    pub fn new_with_options<L: source::Language>(options: LoaderOptions) -> Self {
        Self {
            language: L::NAME,
            extensions: L::FILE_EXTENSIONS,
            inner: Arc::new(|path| {
                source::is_file::<L>(path).then(|| {
                    Ok(source::CodeFile {
                        path: path.to_path_buf(),
                        code: source::Code::<L>::parse(&fs::read_to_string(path)?)
                            .unwrap()
                            .into(),
                    })
                })
            }),
            options,
        }
    }

    pub fn load(&self, path: impl AsRef<Path>) -> Option<Result<source::CodeFile, LoaderError>> {
        let load = self.inner.as_ref();
        load(path.as_ref())
    }
}

#[derive(Debug, Error)]
pub enum LoaderError {
    #[error("TODO: message")]
    Io(#[from] io::Error),
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("TODO: message")]
    ThreadPool(#[from] rayon::ThreadPoolBuildError),
}

#[derive(Debug, Clone, Copy)]
pub struct Progress {
    pub num_extracted: usize,
    pub num_files: usize,
}

#[derive(Debug)]
pub struct Options {
    pub loaders: Vec<Loader>,
    pub max_jobs: Option<NonZero<usize>>,
    #[debug(skip)]
    pub progress_callback: Option<Box<dyn Fn(&Progress) + Send + Sync>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            loaders: DEFAULT_LOADERS.read().unwrap().to_vec(),
            max_jobs: None,
            progress_callback: None,
        }
    }
}

impl Options {
    pub fn with_custom_loaders(&mut self, loaders: Vec<Loader>) -> &mut Self {
        self.loaders.extend(loaders);
        self
    }

    #[cfg(all(feature = "c", feature = "cpp"))]
    pub fn with_h_files_as_cpp(&mut self) -> &mut Self {
        use crate::source::Language;

        static NEW_C_FILE_EXTENSIONS: &'static [&'static str] = &[".c"];

        self.loaders.iter_mut().find_map(|loader| {
            (loader.language == C::NAME).then(|| loader.extensions = NEW_C_FILE_EXTENSIONS)
        });
        self
    }
}

pub fn extract<P>(path: &P) -> Result<Vec<Result<source::CodeFile, LoaderError>>, Error>
where
    P: AsRef<Path> + Sync,
{
    extract_with_options(path, &Options::default())
}

pub fn extract_with_options<P>(
    path: &P,
    options: &Options,
) -> Result<Vec<Result<source::CodeFile, LoaderError>>, Error>
where
    P: AsRef<Path> + Sync,
{
    let files: Vec<_> = options
        .loaders
        .iter()
        .filter_map(|loader| {
            find_files_by_extensions(path.as_ref(), loader.extensions).inspect_err(
            |error| tracing::warn!(%error, language = %loader.language, "Failed to glob files"),
        ).ok()
        })
        .flatten()
        .filter_map(|file| {
            file.inspect_err(|error| {
                let file = error
                    .path()
                    .and_then(|p| p.strip_prefix(path).ok())
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| String::from("<unknown>"));
                tracing::warn!(%error, %file, "Failed to walk source code file");
            })
            .ok()
        })
        .collect();

    let extract_dir = || {
        Ok(files
            .par_iter()
            .filter_map(|path| {
                let num_files = files.len();
                let num_extracted = AtomicUsize::new(0);
                let source_file = extract_file(path, options);
                if source_file.is_none() {
                    tracing::warn!(
                        file = path.display().to_string(),
                        "Could determine loader for source code file"
                    );
                } else if let Some(progress_callback) = &options.progress_callback {
                    let n = num_extracted.fetch_add(1, Ordering::Relaxed) + 1;
                    progress_callback(&Progress {
                        num_extracted: n,
                        num_files,
                    });
                }
                source_file
            })
            .collect())
    };

    run_with_thread_pool(extract_dir, options.max_jobs).map_err(Error::from)?
}

fn extract_file(path: &Path, options: &Options) -> Option<Result<source::CodeFile, LoaderError>> {
    options.loaders.iter().find_map(|loader| loader.load(path))
}

pub fn find_files<L: source::Language>(
    path: &Path,
) -> Result<Vec<Result<PathBuf, WalkError>>, GlobError> {
    find_files_by_extensions(path, L::FILE_EXTENSIONS)
}

fn find_files_by_extensions(
    path: &Path,
    extensions: &[&str],
) -> Result<Vec<Result<PathBuf, WalkError>>, GlobError> {
    let extensions: Vec<_> = extensions
        .into_iter()
        .map(|extension| extension.trim_start_matches("."))
        .collect();
    let pattern = format!("**/*.{{{}}}", extensions.join(","));
    let walker = GlobWalkerBuilder::from_patterns(path, &[pattern]).build()?;
    Ok(walker.map(|entry| entry.map(DirEntry::into_path)).collect())
}
