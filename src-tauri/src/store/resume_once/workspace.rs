//! 作成を確認済みの専用ツリーだけ、予約時の実体に結び付ける。
//! パスの文字列や現在のブランチだけでは、同じ場所に置いた複製を区別できない。
use super::Store;
use crate::ticket_git::{Checkout, plain_meta};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::path::Path;

#[cfg(unix)]
fn directory_id(path: &Path) -> Result<(u64, u128)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && meta.ino() != 0,
        "作業場所の識別情報がありません"
    );
    Ok((meta.dev(), meta.ino().into()))
}

#[cfg(windows)]
fn directory_id(path: &Path) -> Result<(u64, u128)> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FileIdInfo, GetFileInformationByHandleEx,
    };
    let dir = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = FILE_ID_INFO::default();
    // SAFETY: dir の有効なハンドルと FileIdInfo に対応する構造体、その実サイズを渡す。
    if unsafe {
        GetFileInformationByHandleEx(
            dir.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    let id = u128::from_le_bytes(info.FileId.Identifier);
    ensure!(
        id != 0 && dir.metadata()?.is_dir(),
        "作業場所の識別情報がありません"
    );
    Ok((info.VolumeSerialNumber, id))
}

fn identity(checkout: &Checkout) -> Result<Option<String>> {
    let mut digest = Sha256::new();
    let parent = checkout
        .root
        .parent()
        .context("専用の作業場所の親を確認できません")?;
    // 親で会話を開始したチケットもある。起点と登録内容、元の場所も含めて固定する。
    // 先に作業先を上から確認する。親ごと一時的に見えない時も、リンク先には入らない。
    for dir in [
        checkout.root.as_path(),
        parent,
        checkout.source.as_path(),
        checkout.admin.as_path(),
    ] {
        let ancestors = dir.ancestors().filter(|p| p.has_root()).collect::<Vec<_>>();
        for part in ancestors.into_iter().rev() {
            let Some(meta) = plain_meta(part)? else {
                if dir == checkout.root {
                    return Ok(None);
                }
                anyhow::bail!("専用の作業場所の登録先を確認できません");
            };
            ensure!(meta.is_dir(), "専用の作業場所がディレクトリではありません");
            // 削除後に同じ inode が再利用される場合にも、取得可能なら作成時刻を照合する。
            if part == dir
                && let Ok(created) = meta.created()
                && let Ok(age) = created.duration_since(std::time::UNIX_EPOCH)
            {
                digest.update(age.as_nanos().to_le_bytes());
            }
        }
        let (volume, file) = directory_id(dir)?;
        digest.update(volume.to_le_bytes());
        digest.update(file.to_le_bytes());
        digest.update(dir.as_os_str().as_encoded_bytes());
        digest.update([0]);
    }
    for text in [&checkout.branch, &checkout.base, &checkout.commit] {
        digest.update(text.as_bytes());
        digest.update([0]);
    }
    Ok(Some(format!("{:x}", digest.finalize())))
}

pub(super) fn pin(store: &Store, id: i64) -> Result<Option<String>> {
    let Some(checkout) = store.ticket_checkout(id)? else {
        return Ok(None);
    };
    let key = identity(&checkout)?.context("専用の作業場所が見つからないため予約できません")?;
    Ok(Some(key))
}

/// false は専用ルートだけが見つからない場合。権限不足、別物、リンクは失敗にする。
pub(crate) fn ready(store: &Store, id: i64, expected: &str) -> Result<bool> {
    let checkout = store
        .ticket_checkout(id)?
        .context("専用の作業場所の記録を確認できません")?;
    let Some(actual) = identity(&checkout)? else {
        return Ok(false);
    };
    ensure!(
        actual == expected,
        "予約時と異なる作業場所のため再開しませんでした"
    );
    Ok(true)
}
