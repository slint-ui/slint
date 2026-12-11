// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore Bubuntu

//! The location of a .slint file or an asset.

use smol_str::SmolStr;
#[cfg(feature = "std")]
use std::path::{Component, Path, PathBuf};

#[cfg(feature = "std")]
/// Where the compiler loads a .slint file or an asset from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SourcePath {
    /// A file this host opens directly, possibly relative to the working directory.
    File(PathBuf),
    /// A file of the built-in library, such as `fluent/button.slint`.
    Builtin(SmolStr),
    /// A location that only the file loader callback can fetch,
    /// such as `https:`, `vscode-remote:`, or a `file:` URL of another OS (#13674).
    Url(ForeignUrl),
}

#[cfg(feature = "std")]
/// A URL that is neither a native path nor a builtin file on this host.
///
/// It's never a `builtin:` URL, and it's a `file:` URL only when that isn't a native path here,
/// such as a Windows path on Linux, or any `file:` URL on wasm.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, derive_more::Deref)]
pub struct ForeignUrl(url::Url);

#[cfg(feature = "std")]
impl SourcePath {
    /// Parses a native path, or a URL such as `builtin:/…`, `https:…` or `file:…`.
    pub fn new(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        match path.to_str().and_then(parse_url) {
            Some(url) => url.into(),
            None => Self::File(clean_path(path)),
        }
    }

    /// Clones `url` only for a `Url` result; `From<url::Url>` moves it instead.
    pub fn from_url(url: &url::Url) -> Self {
        Self::from_file_url(url).unwrap_or_else(|| Self::Url(ForeignUrl(url.clone())))
    }

    /// The `File` or `Builtin` that `url` names, if any.
    fn from_file_url(url: &url::Url) -> Option<Self> {
        match url.scheme() {
            "builtin" => Some(Self::Builtin(url.path().trim_start_matches('/').into())),
            #[cfg(not(target_arch = "wasm32"))]
            "file" => Some(Self::File(clean_path(&url.to_file_path().ok()?))),
            _ => None,
        }
    }

    /// Returns `None` for a relative `File`.
    pub fn to_url(&self) -> Option<url::Url> {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::File(path) => url::Url::from_file_path(path).ok(),
            #[cfg(target_arch = "wasm32")]
            Self::File(_) => None,
            Self::Builtin(path) => url::Url::parse(&format!("builtin:/{path}")).ok(),
            Self::Url(url) => Some(url.0.clone()),
        }
    }

    /// The URL of `self` taken as a directory, which ends with `/`.
    /// Returns `None` for a relative `File`.
    pub fn to_directory_url(&self) -> Option<url::Url> {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::File(path) => url::Url::from_directory_path(path).ok(),
            _ => self.join(".")?.to_url(),
        }
    }

    /// The inverse of [`Self::new`], with a URL stored as its string.
    #[deprecated(note = "A URL isn't a path: only for public APIs that take a `Path`")]
    pub fn to_legacy_path(&self) -> PathBuf {
        match self {
            Self::File(path) => path.clone(),
            _ => self.to_string().into(),
        }
    }

    pub fn exists(&self) -> bool {
        self.as_native_path().is_some_and(Path::exists)
    }

    /// Whether `self` is a file on the disk, or the error that prevents checking it.
    /// A `Url` or a `Builtin` isn't on the disk, and neither is anything on wasm.
    pub fn try_exists_locally(&self) -> std::io::Result<bool> {
        match self.as_native_path() {
            Some(path) if !cfg!(target_arch = "wasm32") => path.try_exists(),
            _ => Ok(false),
        }
    }

    pub fn is_builtin(&self) -> bool {
        matches!(self, Self::Builtin(_))
    }

    /// Reads a `File` or a `Builtin`; a `Url` is `NotFound`.
    pub fn read(&self) -> std::io::Result<std::borrow::Cow<'static, [u8]>> {
        match self {
            Self::File(path) => std::fs::read(path).map(Into::into),
            Self::Builtin(path) => crate::fileaccess::builtin_contents(path)
                .map(Into::into)
                .ok_or_else(|| std::io::ErrorKind::NotFound.into()),
            Self::Url(_) => Err(std::io::ErrorKind::NotFound.into()),
        }
    }

    /// See [`Self::read`].
    pub fn read_to_string(&self) -> std::io::Result<String> {
        String::from_utf8(self.read()?.into_owned())
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
    }

    pub fn as_native_path(&self) -> Option<&Path> {
        match self {
            Self::File(path) => Some(path),
            _ => None,
        }
    }

    pub fn into_native_path(self) -> Option<PathBuf> {
        match self {
            Self::File(path) => Some(path),
            _ => None,
        }
    }

    /// The directory that contains `self`, or `self` at the root.
    /// A URL that ends with `/` names a directory, whose parent is the directory above.
    pub fn parent(&self) -> Self {
        match self {
            Self::File(path) => Self::File(path.parent().unwrap_or(path).to_owned()),
            _ => self
                .to_url()
                .and_then(|url| url.join(if url.path().ends_with('/') { ".." } else { "." }).ok())
                .map_or(self.clone(), Self::from),
        }
    }

    /// Resolves `relative` against `self` taken as a directory.
    /// A URL in `relative` replaces `self`.
    /// A path from the root replaces the path of a `Url`, keeping its scheme and host,
    /// and replaces any other `self`.
    ///
    /// `relative` follows the import syntax, where `\` separates directories on every host.
    pub fn join(&self, relative: &str) -> Option<Self> {
        let relative = relative.replace('\\', "/");
        if let Self::Url(url) = self
            && is_absolute(&relative)
            && parse_url(&relative).is_none()
        {
            return Some(url.join(&format!("/{}", relative.trim_start_matches('/'))).ok()?.into());
        }
        if is_absolute(&relative) {
            return Some(Self::new(relative));
        }
        if let Self::File(dir) = self {
            return Some(Self::File(clean_path(&dir.join(relative))));
        }
        let mut url = self.to_url()?;
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        Some(url.join(&relative).ok()?.into())
    }

    pub fn file_name(&self) -> Option<&str> {
        let name = match self {
            Self::File(path) => return path.file_name()?.to_str(),
            Self::Builtin(path) => path.as_str(),
            Self::Url(url) => url.path(),
        };
        name.rsplit('/').next().filter(|name| !name.is_empty())
    }

    /// The number of named directories and files in the path, so a file is one deeper than its directory.
    /// The root, a drive, a host, and a trailing `/` don't count.
    pub fn depth(&self) -> usize {
        match self {
            Self::File(path) => path
                .components()
                .filter(|component| matches!(component, Component::Normal(_)))
                .count(),
            Self::Builtin(path) => path.split('/').filter(|segment| !segment.is_empty()).count(),
            Self::Url(url) => url
                .path_segments()
                .map_or(0, |segments| segments.filter(|segment| !segment.is_empty()).count()),
        }
    }

    pub fn extension(&self) -> Option<&str> {
        let (stem, extension) = self.file_name()?.rsplit_once('.')?;
        (!stem.is_empty()).then_some(extension)
    }

    /// The path of `self` from the directory `base`, starting with `..` if `self` is outside of it.
    /// A relative `self` is taken as relative to `base`.
    ///
    /// Returns `None` unless both are a `File` with a common root.
    /// Two drives on Windows have none.
    pub fn relative_to(&self, base: &Self) -> Option<Self> {
        let (Self::File(path), Self::File(base)) = (self, base) else { return None };
        let path = clean_path(&base.join(path));
        let common = path.components().zip(base.components()).take_while(|(a, b)| a == b).count();
        (common > 0).then(|| {
            let parents = base.components().skip(common).map(|_| Component::ParentDir);
            Self::File(parents.chain(path.components().skip(common)).collect())
        })
    }
}

#[cfg(feature = "std")]
/// Whether `path` is a URL or a path from the root on any host, such as `/a`, `\\a` or `C:/a`.
pub fn is_absolute(path: &str) -> bool {
    let windows_root = match path.as_bytes() {
        [b'\\', ..] => true,
        [drive, b':', b'/' | b'\\', ..] => drive.is_ascii_alphabetic(),
        _ => false,
    };
    windows_root || parse_url(path).is_some() || Path::new(path).has_root()
}

#[cfg(feature = "std")]
/// A single-character scheme is a Windows drive letter (`c:\\...`), i.e. a path rather than a URL.
fn parse_url(path: &str) -> Option<url::Url> {
    url::Url::parse(path).ok().filter(|url| url.scheme().len() > 1)
}

#[cfg(feature = "std")]
/// Removes the `.` and `..` components of `path` without looking at the file system.
pub fn clean_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match result.components().next_back() {
                Some(Component::Normal(_)) => {
                    result.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => result.push(".."),
            },
            component => result.push(component),
        }
    }
    if result.as_os_str().is_empty() && !path.as_os_str().is_empty() {
        result.push(".");
    }
    result
}

#[cfg(feature = "std")]
impl From<url::Url> for SourcePath {
    fn from(url: url::Url) -> Self {
        Self::from_file_url(&url).unwrap_or(Self::Url(ForeignUrl(url)))
    }
}

#[cfg(feature = "std")]
/// Written as a URL when it has one, so that another host reads a native path of this one
/// the way it reads the same URL from the editor.
#[cfg(feature = "serde")]
impl serde::Serialize for SourcePath {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.to_url() {
            Some(url) => serializer.serialize_str(url.as_str()),
            None => serializer.collect_str(self),
        }
    }
}

#[cfg(feature = "std")]
#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for SourcePath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::new(String::deserialize(deserializer)?))
    }
}

#[cfg(feature = "std")]
impl Default for SourcePath {
    fn default() -> Self {
        Self::File(PathBuf::new())
    }
}

#[cfg(feature = "std")]
impl std::fmt::Display for SourcePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(path) => path.display().fmt(f),
            Self::Builtin(path) => write!(f, "builtin:/{path}"),
            Self::Url(url) => url.as_str().fmt(f),
        }
    }
}

/// Without std, only the name of the location: the URL, or the path, that a host with std wrote.
#[cfg(not(feature = "std"))]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize), serde(transparent))]
pub struct SourcePath(SmolStr);

#[cfg(not(feature = "std"))]
impl core::fmt::Display for SourcePath {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::assert_matches;

    #[track_caller]
    fn join(base: &str, relative: &str) -> SourcePath {
        SourcePath::new(base).parent().join(relative).unwrap()
    }

    #[test]
    fn kinds() {
        let builtin = SourcePath::new("builtin:///fluent/./button.slint");
        assert_eq!(builtin, SourcePath::Builtin("fluent/button.slint".into()));
        assert_eq!(builtin.to_url().unwrap().as_str(), "builtin:/fluent/button.slint");
        assert_eq!(
            SourcePath::new("C:\\ui\\main.slint"),
            SourcePath::File("C:\\ui\\main.slint".into())
        );
        for url in ["https://slint.dev/a%20b.slint", "vscode-remote://wsl%2Bubuntu/a.slint"] {
            assert_eq!(SourcePath::new(url).to_string(), url);
        }
        assert_eq!(SourcePath::new("ui/./w/../main.slint").extension(), Some("slint"));
        assert_eq!(SourcePath::new("/a/.hidden").extension(), None);
    }

    #[test]
    fn depths() {
        for (path, depth) in [
            ("/", 0),
            ("/ui/main.slint", 2),
            ("ui/main.slint", 2),
            ("builtin:/fluent/button.slint", 2),
            ("https://slint.dev/", 0),
            ("https://slint.dev/ui/", 1),
            ("https://slint.dev/ui/main.slint", 2),
        ] {
            assert_eq!(SourcePath::new(path).depth(), depth, "{path}");
        }
        assert_eq!(SourcePath::new("https://slint.dev/ui/").parent().depth(), 0);
    }

    #[test]
    fn exists_only_on_the_disk() {
        assert!(SourcePath::new(env!("CARGO_MANIFEST_DIR")).try_exists_locally().unwrap());
        assert!(!SourcePath::new("/does/not/exist").try_exists_locally().unwrap());
        assert!(!SourcePath::new("https://slint.dev/").try_exists_locally().unwrap());
        assert!(!SourcePath::new("builtin:/fluent/button.slint").try_exists_locally().unwrap());
    }

    #[test]
    fn directory_urls() {
        let (dir, dir_url) =
            if cfg!(windows) { ("C:/ui", "file:///C:/ui/") } else { ("/ui", "file:///ui/") };
        for (path, url) in [
            (dir.to_string(), dir_url),
            (format!("{dir}/"), dir_url),
            ("https://slint.dev/ui".into(), "https://slint.dev/ui/"),
            ("https://slint.dev/ui/".into(), "https://slint.dev/ui/"),
        ] {
            assert_eq!(SourcePath::new(&path).to_directory_url().unwrap().as_str(), url, "{path}");
        }
    }

    #[test]
    fn parents() {
        for (path, parent) in [
            ("/ui/main.slint", "/ui"),
            ("/", "/"),
            ("https://slint.dev/ui/main.slint", "https://slint.dev/ui/"),
            ("https://slint.dev/ui/", "https://slint.dev/"),
            ("https://slint.dev/", "https://slint.dev/"),
        ] {
            assert_eq!(SourcePath::new(path).parent(), SourcePath::new(parent), "{path}");
        }
    }

    #[test]
    fn joins() {
        assert_eq!(
            join("builtin:/fluent/button.slint", "../common/x.svg"),
            SourcePath::new("builtin:/common/x.svg")
        );
        assert_eq!(
            join("https://slint.dev/ui/main.slint", "img/a b.png"),
            SourcePath::new("https://slint.dev/ui/img/a%20b.png")
        );
        assert_eq!(
            join("https://slint.dev/ui/main.slint", "..\\x.slint"),
            SourcePath::new("https://slint.dev/x.slint")
        );
        assert_eq!(
            join("https://slint.dev/ui/main.slint", "/abs/x.slint"),
            SourcePath::new("https://slint.dev/abs/x.slint")
        );
        assert_eq!(
            join("slint-file:///ui/main.slint", "C:\\abs\\x.slint"),
            SourcePath::new("slint-file:///C:/abs/x.slint")
        );
        assert_eq!(
            join("https://slint.dev/ui/main.slint", "https://example.com/x.slint"),
            SourcePath::new("https://example.com/x.slint")
        );
        assert_eq!(join("/ui/main.slint", "/abs/x.slint"), SourcePath::new("/abs/x.slint"));
        assert_eq!(join("ui/main.slint", "../assets/logo.png"), SourcePath::new("assets/logo.png"));
        assert_eq!(join("main.slint", "x.slint"), SourcePath::new("x.slint"));
        let dir = SourcePath::new("https://slint.dev/lib");
        assert_eq!(dir.join("a.slint").unwrap().to_string(), "https://slint.dev/lib/a.slint");
    }

    #[test]
    fn classification() {
        for (path, absolute) in [
            ("https://foo.bar/", true),
            ("builtin:/foo", true),
            ("/foo/bar", true),
            ("C:/Documents", true),
            ("\\Program Files", true),
            ("C:Documents", false),
            ("foo/bar", false),
            ("./http://foo/bar", false),
        ] {
            assert_eq!(is_absolute(path), absolute, "{path}");
        }
        assert_matches!(SourcePath::new("C:/ui/main.slint"), SourcePath::File(_));
    }

    #[test]
    fn clean_paths() {
        for (path, clean) in [
            ("", ""),
            (".", "."),
            ("ui/..", "."),
            ("ab/.././cb/./././..", "."),
            ("../../ab/../cd", "../../cd"),
            ("a/b/../..", "."),
            ("a/b/../../c", "c"),
            ("/", "/"),
            ("/a/..", "/"),
            ("/../ab/./cd//ef", "/ab/cd/ef"),
            ("a\\b", "a\\b"),
        ] {
            assert_eq!(clean_path(Path::new(path)), Path::new(clean), "{path}");
        }
        assert_eq!(join("ui/main.slint", "sub\\x.slint"), SourcePath::new("ui/sub/x.slint"));
        assert_eq!(join("/ui/main.slint", "\\abs\\x.slint"), SourcePath::new("/abs/x.slint"));
    }

    #[test]
    fn relative_paths() {
        let relative_to =
            |path: &str, base: &str| SourcePath::new(path).relative_to(&SourcePath::new(base));
        for (path, base, relative) in [
            ("/a/b/c.slint", "/a", "b/c.slint"),
            ("/a/c.slint", "/a/b", "../c.slint"),
            ("/x/c.slint", "/a/b", "../../x/c.slint"),
            ("/ab/c.slint", "/a", "../ab/c.slint"),
            ("c.slint", "/a", "c.slint"),
            ("../c.slint", "/a/b", "../c.slint"),
        ] {
            assert_eq!(relative_to(path, base), Some(SourcePath::new(relative)), "{path} {base}");
        }
        assert_eq!(relative_to("/a", "b"), None);
        assert_eq!(relative_to("builtin:/a.slint", "/a"), None);
        assert_eq!(relative_to("https://slint.dev/a.slint", "/a"), None);
        assert_eq!(relative_to("/a", "https://slint.dev/"), None);
        #[cfg(windows)]
        assert_eq!(relative_to("D:/a.slint", "C:/a"), None);
    }

    /// The remote preview asks the editor for imports by the URL it derives back (#13674).
    #[test]
    fn file_urls_of_any_os_round_trip() {
        for s in [
            "file:///mnt/remote%20project/ui/main.slint",
            "file:///C:/Users/me/project/main.slint",
            "file://server/share/main.slint",
        ] {
            let url = url::Url::parse(s).unwrap();
            let path = SourcePath::from_url(&url);
            assert_eq!(path.to_url(), Some(url.clone()));
            let image = path.parent().join("images/logo.png").unwrap();
            assert_eq!(image.to_url(), url.join("images/logo.png").ok(), "{s}");
        }
    }
}
