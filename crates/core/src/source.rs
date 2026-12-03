mod c;
mod subroutine;

use std::{
    any::Any,
    ffi::OsStr,
    fmt::{Debug, Display},
    path::{Path, PathBuf},
    sync::Arc,
};

use crop::{Rope, RopeSlice};
use serde::{Deserialize, Serialize};

use crate::dataset;
#[cfg(feature = "c")]
pub use crate::source::c::C;
pub use crate::source::subroutine::Callable;
pub use crate::source::subroutine::{
    AssociatedFunction, Function, Method, Scope, StaticMethod, Subroutine,
};

#[macro_export]
macro_rules! register_language {
    ($lang:ty) => {
        $crate::inventory::submit! {
            $crate::source::RegisteredLanguage {
                name: <$lang as $crate::source::Language>::NAME,
                extensions: <$lang as $crate::source::Language>::FILE_EXTENSIONS,
                parse: $crate::source::parse_any::<$lang>
            }
        }
    };
}

#[doc(hidden)]
pub fn parse_any<L: Language>(text: Rope) -> Result<AnyCode, String> {
    Code::<L>::reparse(text, None, &ParseOptions::default())
        .map(AnyCode::from)
        .map_err(|e| e.to_string())
}

pub trait Source: Debug + Any + Send + Sync {
    fn language(&self) -> &str;
    fn text(&self) -> &Rope;
    fn callables(&self) -> Vec<&dyn Callable>;
    fn entries(&self) -> Vec<dataset::Entry>;
}

impl Display for dyn Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = self.text();
        write!(f, "{text}")
    }
}

#[derive(Debug, Clone, Default)]
pub struct ParseOptions {
    pub strict: bool,
}

pub trait Language: Sized + Debug + Clone + Send + Sync + 'static {
    const NAME: &str;
    const FILE_EXTENSIONS: &[&str];

    type Tree: Debug + Send + Sync;
    type ParseError: std::error::Error + Send + Sync;
    // TODO: find a better name for this
    type Extra: std::fmt::Debug + Clone + Send + Sync;

    fn reparse_with_options(
        text: &str,
        old_tree: Option<&Self::Tree>,
        options: &ParseOptions,
    ) -> Result<Self::Tree, Self::ParseError>;
    fn subroutines(code: &Arc<ParsedCode<Self>>)
    -> Vec<Result<Subroutine<Self>, Self::ParseError>>;
    fn entry(subroutine: &Subroutine<Self>) -> dataset::Entry;

    fn parse(text: &str) -> Result<Self::Tree, Self::ParseError> {
        Self::reparse(text, None)
    }

    fn parse_with_options(
        text: &str,
        options: &ParseOptions,
    ) -> Result<Self::Tree, Self::ParseError> {
        Self::reparse_with_options(text, None, options)
    }

    fn reparse(text: &str, old_tree: Option<&Self::Tree>) -> Result<Self::Tree, Self::ParseError> {
        Self::reparse_with_options(text, old_tree, &ParseOptions::default())
    }
}

#[doc(hidden)]
pub struct RegisteredLanguage {
    pub name: &'static str,
    pub extensions: &'static [&'static str],
    pub parse: fn(Rope) -> Result<AnyCode, String>,
}

inventory::collect!(RegisteredLanguage);

// TODO: ParsedCode name is somewhat confusing with higher-level Code<L>
#[derive(Debug, Serialize, Deserialize)]
pub struct ParsedCode<L: Language> {
    text: Rope,
    #[serde(skip)]
    tree: L::Tree,
}

impl<L: Language> ParsedCode<L> {
    pub fn tree(&self) -> &L::Tree {
        &self.tree
    }
}

type Subroutines<L> = Arc<[Result<Subroutine<L>, <L as Language>::ParseError>]>;

#[derive(Debug, Clone)]
pub struct Code<L: Language> {
    parsed: Arc<ParsedCode<L>>,
    subroutines: Subroutines<L>,
}

impl<L: Language> Serialize for Code<L> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        AnyCodeRef {
            language: L::NAME,
            text: &self.parsed.text,
        }
        .serialize(s)
    }
}

impl<'de, L: Language> Deserialize<'de> for Code<L> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;

        let AnyCodeOwned { language, text } = AnyCodeOwned::deserialize(d)?;
        if language != L::NAME {
            return Err(D::Error::custom(format!(
                "expected `{}` code, found `{language}`",
                L::NAME
            )));
        }
        Self::reparse(text, None, &ParseOptions::default()).map_err(D::Error::custom)
    }
}

impl<L: Language> Source for Code<L> {
    fn language(&self) -> &str {
        L::NAME
    }

    fn text(&self) -> &Rope {
        &self.parsed.text
    }

    fn callables(&self) -> Vec<&dyn Callable> {
        self.subroutines
            .iter()
            .filter_map(|s| s.as_ref().ok())
            .map(|s| s as &dyn Callable)
            .collect()
    }

    fn entries(&self) -> Vec<dataset::Entry> {
        self.subroutines
            .iter()
            .filter_map(|s| s.as_ref().ok())
            .map(L::entry)
            .collect()
    }
}

impl<L: Language> Code<L> {
    fn reparse(
        text: Rope,
        old_tree: Option<&L::Tree>,
        options: &ParseOptions,
    ) -> Result<Self, L::ParseError> {
        let tree = L::reparse(&text.to_string(), old_tree)?;
        let parsed = Arc::new(ParsedCode { text, tree });
        let mut subroutines = L::subroutines(&parsed);
        if options.strict {
            subroutines = subroutines
                .into_iter()
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .map(Ok)
                .collect();
        }
        Ok(Self {
            parsed,
            subroutines: subroutines.into(),
        })
    }

    pub fn parse(text: &str) -> Result<Self, L::ParseError> {
        Self::parse_with_options(text, &ParseOptions::default())
    }

    pub fn parse_with_options(text: &str, options: &ParseOptions) -> Result<Self, L::ParseError> {
        Self::reparse(Rope::from(text), None, options)
    }

    pub fn has_errors(&self) -> bool {
        self.subroutines.iter().any(Result::is_err)
    }

    pub fn subroutines(&self) -> &[Result<Subroutine<L>, L::ParseError>] {
        &self.subroutines
    }

    pub fn find_subroutine(&self, qualified_identifier: &str) -> Option<&Subroutine<L>> {
        self.subroutines
            .iter()
            .find(|&subroutine| {
                subroutine.as_ref().is_ok_and(|s| {
                    s.name()
                        .as_ref()
                        .map(RopeSlice::to_string)
                        .is_some_and(|name| name == qualified_identifier)
                })
            })
            .map(|r| r.as_ref().ok())
            .flatten()
    }

    fn edit<R>(
        &mut self,
        f: impl FnOnce(&mut Rope) -> R,
        strict: bool,
    ) -> Result<R, L::ParseError> {
        let mut text = self.parsed.text.clone();
        let r = f(&mut text);
        *self = Self::reparse(text, Some(&self.parsed.tree), &ParseOptions::default())?;
        Ok(r)
    }

    pub fn edit_with<R>(&mut self, f: impl FnOnce(&mut Rope) -> R) -> Result<R, L::ParseError> {
        self.edit(f, false)
    }

    pub fn edit_with_strict<R>(
        &mut self,
        f: impl FnOnce(&mut Rope) -> R,
    ) -> Result<R, L::ParseError> {
        self.edit(f, true)
    }

    pub fn edit_definition(&mut self, s: &Subroutine<L>, new: &str) -> Result<(), L::ParseError> {
        debug_assert!(
            Arc::ptr_eq(s.source(), &self.parsed),
            "subroutine is from an older version"
        );
        self.edit_with(|text| text.replace(s.span().clone(), new))
    }

    pub fn edit_definition_strict(
        &mut self,
        subroutine: &Subroutine<L>,
        new_definition: &str,
    ) -> Result<(), L::ParseError> {
        self.edit_with_strict(|code| code.replace(subroutine.span().clone(), new_definition))
    }
}

impl<L: Language> Display for Code<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source: &dyn Source = self;
        write!(f, "{source}")
    }
}

impl<L: Language> From<Code<L>> for AnyCode {
    fn from(value: Code<L>) -> Self {
        AnyCode(Arc::new(value))
    }
}

#[derive(Debug, Clone)]
pub struct AnyCode(Arc<dyn Source>);

#[derive(Serialize)]
struct AnyCodeRef<'a> {
    language: &'a str,
    text: &'a Rope,
}

#[derive(Deserialize)]
struct AnyCodeOwned {
    language: String,
    text: Rope,
}

impl Serialize for AnyCode {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        AnyCodeRef {
            language: self.language(),
            text: self.text(),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for AnyCode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;

        let AnyCodeOwned { language, text } = AnyCodeOwned::deserialize(d)?;
        let registered = inventory::iter::<RegisteredLanguage>()
            .find(|l| l.name == language)
            .ok_or_else(|| D::Error::custom(format!("unregistered language `{language}`")))?;
        (registered.parse)(text).map_err(D::Error::custom)
    }
}

impl Source for AnyCode {
    fn language(&self) -> &str {
        self.0.language()
    }

    fn text(&self) -> &Rope {
        self.0.text()
    }

    fn callables(&self) -> Vec<&dyn Callable> {
        self.0.callables()
    }

    fn entries(&self) -> Vec<dataset::Entry> {
        self.0.entries()
    }
}

impl AnyCode {
    pub fn as_language<L: Language>(&self) -> Option<&Code<L>> {
        let any: &dyn Any = &*self.0;
        any.downcast_ref::<Code<L>>()
    }

    #[cfg(feature = "c")]
    pub fn as_c(&self) -> Option<&Code<C>> {
        self.as_language()
    }
}

impl Display for AnyCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source = &self.0;
        write!(f, "{source}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeFile {
    pub path: PathBuf,
    pub code: AnyCode,
}

pub fn is_file<L>(path: &Path) -> bool
where
    L: Language,
{
    let Some(extension) = path.extension().and_then(OsStr::to_str) else {
        return false;
    };
    L::FILE_EXTENSIONS
        .iter()
        .any(|ext| ext.trim_start_matches('.').eq_ignore_ascii_case(extension))
}
