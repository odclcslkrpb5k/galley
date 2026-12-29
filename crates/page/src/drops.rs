//! Files dropped on the page.

use std::os::unix::ffi::OsStringExt as _;
use std::path::PathBuf;

/// The files of this machine in a `text/uri-list`, which another program wrote.
pub(crate) fn dropped_files(list: &[u8]) -> Vec<PathBuf> {
    list.split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let line = line.trim_ascii();
            let path = line
                .strip_prefix(b"file://localhost/")
                .or_else(|| line.strip_prefix(b"file:///"))?;
            let mut bytes = b"/".to_vec();
            bytes.extend(unescaped(path)?);
            (!bytes.contains(&0)).then(|| PathBuf::from(std::ffi::OsString::from_vec(bytes)))
        })
        .collect()
}

/// `%20` and the like as bytes; `None` for one that is not whole.
fn unescaped(text: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.iter();
    while let Some(&byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let mut digit = || char::from(*rest.next()?).to_digit(16);
        let (high, low) = (digit()?, digit()?);
        bytes.push(u8::try_from(high * 16 + low).ok()?);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_files_are_those_of_this_machine() {
        let list = b"# a comment\r\nfile:///a/b%20c.md\r\nfile://localhost/d.md\r\n\
                     file://elsewhere/e.md\r\nhttps://x.org/f.md\r\nfile:///g%2\r\nfile:///h%00\r\n\
                     file:///%C3%A9%ff.md";
        let files = dropped_files(list);
        let odd = PathBuf::from(std::ffi::OsString::from_vec(b"/\xc3\xa9\xff.md".to_vec()));
        assert_eq!(files, [PathBuf::from("/a/b c.md"), "/d.md".into(), odd]);
        assert_eq!(dropped_files(b""), Vec::<PathBuf>::new());
    }
}
