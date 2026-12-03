#![cfg_attr(docsrs, feature(doc_cfg))]

use std::num::NonZero;

#[doc(hidden)]
pub use inventory; // so the register_language macro works in downstream crates
use rayon::{ThreadPoolBuildError, ThreadPoolBuilder};

pub use crate::extractor::{Error as ExtractorError, Options as ExtractorOptions};
pub use crate::pipeline::{
    Options, run as create_dataset, run_with_options as create_dataset_with_options,
};

pub mod dataset;
pub mod extractor;
pub mod pipeline;
pub mod source;
pub mod transformer;

pub(crate) fn run_with_thread_pool<F, R>(
    f: F,
    max_jobs: Option<NonZero<usize>>,
) -> Result<R, ThreadPoolBuildError>
where
    F: FnOnce() -> R + Send,
    R: Send,
{
    if let Some(max_jobs) = max_jobs {
        // Create thread pool with specified number of threads
        Ok(ThreadPoolBuilder::new()
            .num_threads(max_jobs.get())
            .build()?
            .install(f))
    } else {
        // Use global thread pool
        Ok(f())
    }
}

pub fn add(left: u64, right: u64) -> u64 {
    left + right
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_works() {
        let result = add(2, 2);
        assert_eq!(result, 4);
    }
}
