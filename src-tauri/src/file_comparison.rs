//! 本人が選んだファイルの二時点の内容を比較する。実行役の再読全文があれば同時に照合する。
//! 途中の書き戻しや、変更した主体は分からない。本文・指紋・パスは永続化しない。
use sha2::{Digest, Sha256};
use std::{
    fmt,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const BLOCK: usize = 16 * 1024;
pub(crate) const MAX_LINES: usize = 4096;
type Fingerprint = [u8; 32];
type LineIndex = Box<[Fingerprint]>;

/// 親セッションの、先頭から末尾まで省略のない読み取りに限る。
/// ACP が各行を LF でつないだ後の本文なので、ここでは末尾を切り詰めない。
#[derive(Clone)]
pub(crate) struct TextWitness {
    digest: Fingerprint,
    rows: u32,
}

impl fmt::Debug for TextWitness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TextWitness([redacted])")
    }
}

impl TextWitness {
    pub(crate) fn from_read(text: &str) -> Option<Self> {
        // 空の表示では空ファイルと空行を区別できない。置換文字も復号時の欠落と区別できない。
        if text.is_empty() || text.len() as u64 > MAX_BYTES || text.starts_with('\u{feff}') {
            return None;
        }
        let mut rows = 1;
        for ch in text.chars() {
            match ch {
                '\n' => rows += 1,
                '\t' => {}
                _ if ch.is_control() || ch == char::REPLACEMENT_CHARACTER => return None,
                _ => {}
            }
        }
        Some(Self {
            digest: Sha256::digest(text.as_bytes()).into(),
            rows,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MatchBasis {
    Denial,
    Report,
    Both,
    Neither,
}

pub(crate) struct Sample {
    path: String,
    resolved: PathBuf,
    identity: (u64, u128),
    digest: Fingerprint,
    lines: Option<LineIndex>,
    text: Option<Fingerprint>,
    // 削除直後に同じ inode 番号を再利用されないよう、許可の寿命だけ保持する。
    #[cfg(unix)]
    _pin: File,
}

impl fmt::Debug for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sample([redacted])")
    }
}

#[derive(PartialEq)]
struct Stamp {
    identity: (u64, u128),
    size: u64,
    modified: SystemTime,
    changed: (i64, i64),
}

pub(crate) fn sample(path: &str, resolved: &Path) -> Option<Sample> {
    capture(path, resolved, None)
}

#[cfg(test)]
pub(crate) fn compare(before: &Sample, path: &str, resolved: &Path) -> Option<bool> {
    compare_with_line(before, path, resolved).map(|(same, _)| same)
}

#[cfg(test)]
pub(crate) fn compare_with_line(
    before: &Sample,
    path: &str,
    resolved: &Path,
) -> Option<(bool, Option<u32>)> {
    compare_basis(before, path, resolved, None).map(|(same, line, _)| (same, line))
}

/// 別の実体、読取中の変化、判定不能はいずれも None。違うファイルの本文は読まない。
/// 旧来のバイト比較と最初の差の行番号は、実行役の読取結果との照合とは独立。
pub(crate) fn compare_basis(
    before: &Sample,
    path: &str,
    resolved: &Path,
    witness: Option<(&TextWitness, u32)>,
) -> Option<(bool, Option<u32>, Option<MatchBasis>)> {
    if before.path != path || before.resolved.as_os_str() != resolved.as_os_str() {
        return None;
    }
    let after = capture(path, resolved, Some(before.identity))?;
    let basis = witness.and_then(|(read, row)| {
        // 対象行は実際に読んだ本文の行。後からその行が削除されていても照合できる。
        if !(1..=read.rows).contains(&row) {
            return None;
        }
        Some(
            match (read.digest == before.text?, read.digest == after.text?) {
                (true, true) => MatchBasis::Both,
                (true, false) => MatchBasis::Denial,
                (false, true) => MatchBasis::Report,
                (false, false) => MatchBasis::Neither,
            },
        )
    });
    if before.digest == after.digest {
        return Some((true, None, basis));
    }
    let line = before
        .lines
        .as_deref()
        .zip(after.lines.as_deref())
        .and_then(|(a, b)| {
            a.iter()
                .zip(b)
                .position(|(left, right)| left != right)
                .or_else(|| (a.len() != b.len()).then_some(a.len().min(b.len())))
                .map(|index| index as u32 + 1)
        });
    Some((false, line, basis))
}

/// 照合専用。CRLF を LF とし、最後の改行一つだけを除く。
/// ブロック末尾の CR は次の先頭が LF か、LF は後続に本文があるかを待つ。
#[derive(Default)]
struct AcpDigest {
    hash: Sha256,
    started: bool,
    pending_cr: bool,
    pending_lf: bool,
}

impl AcpDigest {
    fn update(&mut self, block: &mut [u8]) -> bool {
        if block.is_empty() {
            return true;
        }
        if !self.started && block.starts_with(b"\xef\xbb\xbf") {
            return false;
        }
        self.started = true;
        if self.pending_lf {
            self.hash.update(b"\n");
        }
        let mut len = block.len();
        if self.pending_cr || block.contains(&b'\r') {
            len = 0;
            for i in 0..block.len() {
                let byte = block[i];
                if self.pending_cr && byte != b'\n' {
                    return false;
                }
                self.pending_cr = byte == b'\r';
                if !self.pending_cr {
                    block[len] = byte;
                    len += 1;
                }
            }
        }
        self.pending_lf = block[..len].ends_with(b"\n");
        self.hash
            .update(&block[..len - usize::from(self.pending_lf)]);
        true
    }

    fn finish(self) -> Option<Fingerprint> {
        (!self.pending_cr).then(|| self.hash.finalize().into())
    }
}

/// 次のブロックで検査する UTF-8 の末尾（最大3バイト）。途中の不正列や制御文字は除外する。
fn text_tail(bytes: &[u8]) -> Option<usize> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    text.chars()
        .all(|ch| !ch.is_control() || matches!(ch, '\r' | '\n' | '\t'))
        .then_some(bytes.len() - text.len())
}

struct Fingerprints {
    digest: Fingerprint,
    lines: Option<LineIndex>,
    text: Option<Fingerprint>,
}

/// 先頭から各 LF までの指紋を全体の計算から分岐する。1許可あたり行の記録は最大128KiB。
/// 行数上限後も、ファイルの末尾まで文字コードと全体の指紋を確認する。
fn fingerprints(reader: &mut impl Read) -> Option<Fingerprints> {
    let mut hash = Sha256::new();
    let mut acp = Some(AcpDigest::default());
    let mut lines = Some(Vec::new());
    let mut buf = [0u8; BLOCK + 3];
    let mut carry = 0;
    let mut terminated = true;
    loop {
        let n = reader.read(&mut buf[carry..carry + BLOCK]).ok()?;
        if n == 0 {
            break;
        }
        let end = carry + n;
        let tail = lines.as_ref().and_then(|_| text_tail(&buf[..end]));
        if tail.is_none() {
            lines = None;
        }

        // 前のブロックから持ち越したバイトは文字の判定だけに使い、二度加算しない。
        let mut fresh = &buf[carry..end];
        if let Some(marks) = &mut lines {
            while marks.len() < MAX_LINES
                && let Some(i) = fresh.iter().position(|&b| b == b'\n')
            {
                hash.update(&fresh[..=i]);
                marks.push(hash.clone().finalize().into());
                fresh = &fresh[i + 1..];
            }
        }
        hash.update(fresh);
        terminated = buf[end - 1] == b'\n';
        carry = tail.unwrap_or(0);
        // 元のバイトでの計算後、UTF-8 と確定した部分だけをその場で変換する。
        // 末尾の未確定な文字を含む最大3バイトには触れない。
        if tail.is_none()
            || acp
                .as_mut()
                .is_some_and(|a| !a.update(&mut buf[..end - carry]))
        {
            acp = None;
        }
        buf.copy_within(end - carry..end, 0);
    }
    let digest = hash.finalize().into();
    if carry != 0 {
        lines = None;
        acp = None;
    }
    if !terminated
        && let Some(marks) = &mut lines
        && marks.len() < MAX_LINES
    {
        marks.push(digest);
    }
    Some(Fingerprints {
        digest,
        lines: lines.map(Vec::into_boxed_slice),
        text: acp.and_then(AcpDigest::finish),
    })
}

fn capture(path: &str, resolved: &Path, expected: Option<(u64, u128)>) -> Option<Sample> {
    if !Path::new(path).is_absolute()
        || !resolved.is_absolute()
        || path.chars().any(char::is_control)
        || path
            .split(['/', '\\'])
            .any(|part| matches!(part, "." | ".."))
    {
        return None;
    }
    let mut file = local::open(path, resolved)?;
    let start = local::stamp(&file)?;
    if start.size > MAX_BYTES || expected.is_some_and(|id| id != start.identity) {
        return None;
    }
    let mut reader = file.by_ref().take(start.size + 1);
    let Fingerprints {
        digest,
        lines,
        text,
    } = fingerprints(&mut reader)?;
    // 長さが変わらない上書きや、読んだハンドルだけが古い実体を指す場合も除く。
    if reader.limit() != 1
        || local::stamp(&file)? != start
        || local::stamp(&local::open(path, resolved)?)? != start
    {
        return None;
    }
    Some(Sample {
        path: path.into(),
        resolved: resolved.into(),
        identity: start.identity,
        digest,
        lines,
        text,
        #[cfg(unix)]
        _pin: file,
    })
}

#[cfg(windows)]
mod local {
    use super::{File, Path, Stamp};
    use std::{
        ffi::OsString,
        fs::OpenOptions,
        os::windows::{
            ffi::OsStringExt,
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        },
    };
    use windows_sys::Win32::Storage::FileSystem::*;

    const FLAGS: u32 = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL;
    const EXCLUDED: u32 = FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        | FILE_ATTRIBUTE_DEVICE;

    fn normal(name: &str) -> bool {
        if name.is_empty()
            || name.ends_with(['.', ' '])
            || name.contains([':', '*', '?', '"', '<', '>', '|'])
        {
            return false;
        }
        // NUL.txt や COM¹ もデバイス名になる。
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        !matches!(
            stem.as_str(),
            "NUL" | "CON" | "PRN" | "AUX" | "CONIN$" | "CONOUT$" | "CLOCK$"
        ) && !stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                matches!(
                    suffix,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
    }

    pub(super) fn local_path(path: &str) -> Option<u8> {
        // ドライブ絶対パスだけを許す。UNC・デバイス・代替ストリームは問い合わせ前に除外する。
        let bytes = path.as_bytes();
        if bytes.len() < 4
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || !matches!(bytes[2], b'/' | b'\\')
            || !path[3..].split(['/', '\\']).all(normal)
        {
            return None;
        }
        Some(bytes[0])
    }

    pub(super) fn open(path: &str, resolved: &Path) -> Option<File> {
        let drive = [local_path(path)? as u16, b':' as u16, b'\\' as u16, 0];
        // SAFETY: NUL 終端のドライブのルート。3 は DRIVE_FIXED。
        if unsafe { GetDriveTypeW(drive.as_ptr()) } != 3 {
            return None;
        }

        // 上から順に、リンクをたどらず開く。子を開く間は親の置き換えを許さない。
        let path = Path::new(path);
        let mut parents = Vec::new();
        for part in path
            .ancestors()
            .skip(1)
            .filter(|p| p.parent().is_some())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let dir = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FLAGS | FILE_FLAG_BACKUP_SEMANTICS)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(part)
                .ok()?;
            let meta = dir.metadata().ok()?;
            if !meta.is_dir() || meta.file_attributes() & EXCLUDED != 0 {
                return None;
            }
            parents.push(dir);
        }
        // 既に書き込み中なら測らない。読み終わったら直ちに閉じる。
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FLAGS)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.file_attributes() & EXCLUDED != 0 {
            return None;
        }
        let handle = file.as_raw_handle();
        let mut name = vec![0u16; 32768];
        // SAFETY: 有効なハンドルと UTF-16 の出力先および要素数を渡す。
        let len = unsafe {
            if GetFileType(handle) != FILE_TYPE_DISK {
                return None;
            }
            GetFinalPathNameByHandleW(
                handle,
                name.as_mut_ptr(),
                name.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if len == 0
            || len >= name.len()
            || OsString::from_wide(&name[..len]) != resolved.as_os_str()
        {
            return None;
        }
        Some(file)
    }

    pub(super) fn stamp(file: &File) -> Option<Stamp> {
        let mut info = FILE_ID_INFO::default();
        let mut times = FILE_BASIC_INFO::default();
        // SAFETY: ハンドルは file の生存中。情報クラスと同じ種類・サイズの構造体を渡す。
        unsafe {
            if GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                std::ptr::from_mut(&mut info).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ) == 0
                || GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileBasicInfo,
                    std::ptr::from_mut(&mut times).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                ) == 0
            {
                return None;
            }
        }
        let id = u128::from_le_bytes(info.FileId.Identifier);
        if id == 0 || times.FileAttributes & EXCLUDED != 0 {
            return None;
        }
        let meta = file.metadata().ok()?;
        Some(Stamp {
            identity: (info.VolumeSerialNumber, id),
            size: meta.len(),
            modified: meta.modified().ok()?,
            changed: (times.ChangeTime, times.CreationTime),
        })
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod local {
    use super::{File, Path, Stamp};
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};

    pub(super) fn stamp(file: &File) -> Option<Stamp> {
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.ino() == 0 || meta.nlink() != 1 {
            return None;
        }
        Some(Stamp {
            identity: (meta.dev(), meta.ino().into()),
            size: meta.len(),
            modified: meta.modified().ok()?,
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }

    fn filesystem(file: &File) -> Option<libc::statfs> {
        let mut out = std::mem::MaybeUninit::uninit();
        // SAFETY: 有効な fd と出力先を渡し、成功時だけ結果を使う。
        unsafe {
            if libc::fstatfs(file.as_raw_fd(), out.as_mut_ptr()) != 0 {
                return None;
            }
            Some(out.assume_init())
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn open(path: &str, resolved: &Path) -> Option<File> {
        use std::{ffi::CString, os::fd::FromRawFd};
        if Path::new(path).as_os_str() != resolved.as_os_str() {
            return None;
        }
        // 初めはデバイスを起動せずに実体だけを固定。リンク・マウント境界は越えない。
        // 古いカーネルや別マウントの場合は比較不可とする。
        let name = CString::new(path).ok()?;
        // SAFETY: open_how の各メンバーは整数で、カーネル仕様どおり全体をゼロ初期化する。
        let mut how: libc::open_how = unsafe { std::mem::zeroed() };
        how.flags = (libc::O_PATH | libc::O_CLOEXEC) as u64;
        how.resolve = libc::RESOLVE_NO_XDEV | libc::RESOLVE_NO_SYMLINKS;
        // SAFETY: NUL 終端名、open_how への参照とそのサイズ。成功した fd の所有権だけを File に渡す。
        let pin = unsafe {
            let fd = libc::syscall(
                libc::SYS_openat2,
                libc::AT_FDCWD,
                name.as_ptr(),
                &how,
                size_of::<libc::open_how>(),
            );
            if fd < 0 {
                return None;
            }
            File::from_raw_fd(fd as i32)
        };
        let kind = filesystem(&pin)?.f_type as u32;
        // ext2/3/4, btrfs, XFS, tmpfs, overlayfs
        if !matches!(
            kind,
            0xef53 | 0x9123683e | 0x58465342 | 0x01021994 | 0x794c7630
        ) {
            return None;
        }
        let expected = stamp(&pin)?;
        let file = File::open(format!("/proc/self/fd/{}", pin.as_raw_fd())).ok()?;
        (stamp(&file)? == expected).then_some(file)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn open(path: &str, resolved: &Path) -> Option<File> {
        use std::{
            fs::{self, OpenOptions},
            os::unix::fs::OpenOptionsExt,
        };
        let path = Path::new(path);
        if path.as_os_str() != resolved.as_os_str() {
            return None;
        }
        let flags = libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK | libc::O_NOCTTY;
        for dir in path
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let handle = OpenOptions::new()
                .read(true)
                .custom_flags(flags | libc::O_DIRECTORY)
                .open(dir)
                .ok()?;
            if filesystem(&handle)?.f_flags & libc::MNT_LOCAL as u32 == 0 {
                return None;
            }
        }
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return None;
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(flags | libc::O_NOFOLLOW)
            .open(path)
            .ok()?;
        if filesystem(&file)?.f_flags & libc::MNT_LOCAL as u32 == 0
            || stamp(&file)?.identity != (meta.dev(), meta.ino().into())
        {
            return None;
        }
        Some(file)
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod local {
    use super::{File, Path, Stamp};
    pub(super) fn open(_: &str, _: &Path) -> Option<File> {
        None
    }
    pub(super) fn stamp(_: &File) -> Option<Stamp> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn books() -> (tempfile::TempDir, String, PathBuf) {
        // Windows の隔離された TEMP は祖先の属性を調べられない。テスト用の作業場所内に作る。
        #[cfg(windows)]
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        #[cfg(not(windows))]
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("新刊の在庫.csv");
        fs::write(&file, b"copies,12\n").unwrap();
        let resolved = file.canonicalize().unwrap();
        #[cfg(unix)]
        let file = resolved.clone();
        (dir, file.to_str().unwrap().into(), resolved)
    }

    #[test]
    fn complete_read_must_match_the_whole_text_and_include_the_requested_row() {
        let (_dir, path, target) = books();
        fs::write(&path, "在庫\r\n十二\r\n三\r\n").unwrap();
        let before = sample(&path, &target).unwrap();
        fs::write(&path, "在庫\r\n十三\r\n").unwrap();
        let old = TextWitness::from_read("在庫\n十二\n三").unwrap();
        let new = TextWitness::from_read("在庫\n十三").unwrap();
        let other = TextWitness::from_read("在庫\n十四").unwrap();
        assert_eq!(format!("{old:?}"), "TextWitness([redacted])");
        for (witness, expected) in [
            (Some((&old, 3)), Some(MatchBasis::Denial)),
            (Some((&new, 1)), Some(MatchBasis::Report)),
            (Some((&other, 1)), Some(MatchBasis::Neither)),
            (Some((&new, 3)), None),
            (Some((&old, 0)), None),
            (None, None),
        ] {
            assert_eq!(
                compare_basis(&before, &path, &target, witness),
                Some((false, Some(2), expected))
            );
        }
    }

    #[test]
    fn display_normalization_is_independent_of_physical_line_comparison() {
        let (_dir, path, target) = books();
        fs::write(&path, "A\r\nB\r\n").unwrap();
        let before = sample(&path, &target).unwrap();
        let read = TextWitness::from_read("A\nB").unwrap();
        assert_eq!(
            compare_basis(&before, &path, &target, Some((&read, 2))),
            Some((true, None, Some(MatchBasis::Both)))
        );
        // 二時点が同一でも、途中に読んだ版が異なる場合がある。
        let intermediate = TextWitness::from_read("A\nC").unwrap();
        assert_eq!(
            compare_basis(&before, &path, &target, Some((&intermediate, 1))),
            Some((true, None, Some(MatchBasis::Neither)))
        );
        fs::write(&path, "A\nB").unwrap();
        assert_eq!(
            compare_basis(&before, &path, &target, Some((&read, 2))),
            Some((false, Some(1), Some(MatchBasis::Both)))
        );
        fs::write(&path, "A\n\n").unwrap();
        let before = sample(&path, &target).unwrap();
        let read = TextWitness::from_read("A\n").unwrap();
        fs::write(&path, "A\n").unwrap();
        assert_eq!(
            compare_basis(&before, &path, &target, Some((&read, 2))),
            Some((false, Some(2), Some(MatchBasis::Denial)))
        );
    }

    #[test]
    fn split_crlf_and_utf8_produce_the_same_text_digest_as_a_complete_read() {
        struct Tiny<'a>(&'a [u8]);
        impl Read for Tiny<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(&mut buf[..1])
            }
        }
        let raw = "📚\r\n\r\n本\t3\n\r\n".as_bytes();
        let read = TextWitness::from_read("📚\n\n本\t3\n").unwrap();
        let result = fingerprints(&mut Tiny(raw)).unwrap();
        assert_eq!(result.text, Some(read.digest));
        assert_eq!(result.digest, Fingerprint::from(Sha256::digest(raw)));
        for invalid in ["\u{feff}A", "a\rb", "a\r", "a\r\r\n"] {
            assert!(
                fingerprints(&mut Tiny(invalid.as_bytes()))
                    .unwrap()
                    .text
                    .is_none()
            );
        }
    }

    #[test]
    fn ambiguous_or_invalid_text_does_not_establish_a_match_or_mismatch() {
        for invalid in [
            "",
            "\u{feff}A",
            "A\r",
            "A\r\nB",
            "a\0",
            "a\u{85}",
            "\u{fffd}",
        ] {
            assert!(TextWitness::from_read(invalid).is_none());
        }
        let (_dir, path, target) = books();
        let before = sample(&path, &target).unwrap();
        let read = TextWitness::from_read("copies,12").unwrap();
        for (bad, expected_line) in [
            (b"\xef\xbb\xbfcopies,12\n".as_slice(), Some(1)),
            (b"copies,12\r", Some(1)),
            (b"copies,\xff", None),
            (b"copies,\xe3\x81", None),
            (b"copies,\0", None),
        ] {
            fs::write(&path, bad).unwrap();
            let expected = Some((false, expected_line, None));
            assert_eq!(
                compare_basis(&before, &path, &target, Some((&read, 1))),
                expected
            );
            let invalid = sample(&path, &target).unwrap();
            fs::write(&path, b"copies,12\n").unwrap();
            assert_eq!(
                compare_basis(&invalid, &path, &target, Some((&read, 1))),
                expected
            );
        }
    }

    #[test]
    fn compares_only_the_two_endpoints() {
        fn thread_safe<T: Send + Sync>() {}
        thread_safe::<Sample>();
        let (_dir, path, target) = books();
        let before = sample(&path, &target).unwrap();
        assert_eq!(format!("{before:?}"), "Sample([redacted])");
        assert_eq!(compare(&before, &path, &target), Some(true));
        fs::write(&path, b"copies,13\n").unwrap();
        assert_eq!(compare(&before, &path, &target), Some(false));
        fs::write(&path, b"copies,12\n").unwrap();
        assert_eq!(compare(&before, &path, &target), Some(true));
    }

    #[test]
    fn first_physical_line_includes_terminators_and_no_phantom_last_row() {
        let (_dir, path, target) = books();
        for (a, b, line) in [
            ("", "新刊", 1),
            ("在庫\n", "在庫\n追加", 2),
            ("在庫\n", "在庫\n\n", 2),
            ("在庫\n12", "在庫\n12\n", 2),
            ("在庫\r\n12", "在庫\n12", 1),
            (
                "題名\t数\r\n\n新刊\t12\n完",
                "題名\t数\r\n\n新刊\t13\n未",
                3,
            ),
            ("旧刊\r新刊", "旧刊\r予約", 1),
        ] {
            fs::write(&path, a).unwrap();
            let old = sample(&path, &target).unwrap();
            assert_eq!(compare_with_line(&old, &path, &target), Some((true, None)));
            fs::write(&path, b).unwrap();
            let changed = Some((false, Some(line)));
            assert_eq!(compare_with_line(&old, &path, &target), changed);
            let new = sample(&path, &target).unwrap();
            fs::write(&path, a).unwrap();
            assert_eq!(compare_with_line(&new, &path, &target), changed);
        }
    }

    #[test]
    fn split_utf8_and_long_lines_keep_the_original_whole_file_digest() {
        let (_dir, path, target) = books();
        for left in 1..=3 {
            let text = format!("{}\u{1f4da}\n在庫\n", "a".repeat(BLOCK - left));
            fs::write(&path, &text).unwrap();
            let before = sample(&path, &target).unwrap();
            let expected: Fingerprint = Sha256::digest(text.as_bytes()).into();
            assert_eq!(before.digest, expected);
            fs::write(&path, text.replace("在庫", "予約")).unwrap();
            assert_eq!(
                compare_with_line(&before, &path, &target),
                Some((false, Some(2)))
            );
        }
    }

    #[test]
    fn invalid_utf8_and_controls_on_either_side_preclude_line_numbers() {
        let (_dir, path, target) = books();
        let text = sample(&path, &target).unwrap();
        for suffix in [
            b"\0".as_slice(),
            b"\x0c",
            b"\x7f",
            b"\xc2\x85",
            b"\xff",
            b"\xe3\x81",
            b"\xed\xa0\x80",
        ] {
            fs::write(&path, [b"other\n".as_slice(), suffix].concat()).unwrap();
            assert_eq!(
                compare_with_line(&text, &path, &target),
                Some((false, None))
            );
            let binary = sample(&path, &target).unwrap();
            assert!(binary.lines.is_none());
            assert_eq!(
                compare_with_line(&binary, &path, &target),
                Some((true, None))
            );
            fs::write(&path, b"copies,12\n").unwrap();
            assert_eq!(
                compare_with_line(&binary, &path, &target),
                Some((false, None))
            );
        }
    }

    #[test]
    fn beyond_line_limit_text_validation_and_byte_comparison_still_cover_the_tail() {
        let (_dir, path, target) = books();
        let mut data = vec![b'\n'; MAX_LINES + 1];
        fs::write(&path, &data).unwrap();
        let before = sample(&path, &target).unwrap();
        assert_eq!(before.lines.as_ref().unwrap().len(), MAX_LINES);
        data[MAX_LINES] = b'a';
        fs::write(&path, &data).unwrap();
        let read = TextWitness::from_read(std::str::from_utf8(&data).unwrap()).unwrap();
        assert_eq!(
            compare_basis(&before, &path, &target, Some((&read, MAX_LINES as u32 + 1))),
            Some((false, None, Some(MatchBasis::Report)))
        );
        assert_eq!(
            compare_with_line(&before, &path, &target),
            Some((false, None))
        );
        data[MAX_LINES - 1] = b'b';
        fs::write(&path, &data).unwrap();
        assert_eq!(
            compare_with_line(&before, &path, &target),
            Some((false, Some(MAX_LINES as u32)))
        );
        data.resize(BLOCK * 2, b'x');
        data.push(0);
        fs::write(&path, &data).unwrap();
        assert_eq!(
            compare_with_line(&before, &path, &target),
            Some((false, None))
        );
    }

    #[test]
    fn same_path_with_a_replacement_or_wrong_grant_is_unknown() {
        let (dir, path, target) = books();
        let before = sample(&path, &target).unwrap();
        let other = dir.path().join("other.csv");
        fs::write(&other, b"copies,12\n").unwrap();
        let resolved_other = other.canonicalize().unwrap();
        assert!(sample(&path, &resolved_other).is_none());
        assert!(compare(&before, other.to_str().unwrap(), &resolved_other).is_none());
        assert!(compare(&before, &path, &resolved_other).is_none());
        fs::remove_file(&path).unwrap();
        assert!(compare(&before, &path, &target).is_none());
        fs::rename(other, &path).unwrap();
        assert!(compare(&before, &path, &target).is_none());
        let read = TextWitness::from_read("copies,12").unwrap();
        assert!(compare_basis(&before, &path, &target, Some((&read, 1))).is_none());
        assert!(sample(&path, &target).is_some());
    }

    #[test]
    fn a_file_at_the_byte_limit_can_fill_every_line_slot() {
        let (_dir, path, target) = books();
        let mut data = std::io::repeat(b'\n')
            .take(MAX_LINES as u64)
            .chain(std::io::repeat(b'a').take(MAX_BYTES - MAX_LINES as u64));
        assert_eq!(
            std::io::copy(&mut data, &mut File::create(&path).unwrap()).unwrap(),
            MAX_BYTES
        );
        let sample = sample(&path, &target).unwrap();
        assert_eq!(sample.lines.as_deref().unwrap().len(), MAX_LINES);
        File::create(&path).unwrap().set_len(MAX_BYTES + 1).unwrap();
        assert!(compare_with_line(&sample, &path, &target).is_none());
    }

    #[test]
    fn size_is_checked_on_every_read() {
        let (dir, path, target) = books();
        let before = sample(&path, &target).unwrap();
        File::create(&path).unwrap().set_len(MAX_BYTES + 1).unwrap();
        assert!(sample(&path, &target).is_none());
        assert!(compare(&before, &path, &target).is_none());
        assert!(
            sample(
                dir.path().to_str().unwrap(),
                &dir.path().canonicalize().unwrap()
            )
            .is_none()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_concurrent_writer_reserved_paths_and_streams() {
        let (_dir, path, target) = books();
        let before = sample(&path, &target).unwrap();
        let _writer = fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert!(compare(&before, &path, &target).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn rejects_unsafe_names_before_querying_the_volume() {
        assert_eq!(local::local_path(r"C:\books\comments.csv"), Some(b'C'));
        for name in [
            r"\\server\book.csv",
            r"\\.\pipe\book",
            r"C:\NUL.csv",
            r"C:\COM¹",
            r"C:\books:other",
        ] {
            assert!(local::local_path(name).is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn aliases_do_not_inherit_the_grant() {
        let (dir, path, target) = books();
        let link = dir.path().canonicalize().unwrap().join("alias.csv");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(sample(link.to_str().unwrap(), &target).is_none());
        assert!(sample(link.to_str().unwrap(), &link).is_none());
    }
}
