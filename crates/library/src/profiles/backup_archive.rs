use super::backup_identity::{FileIdentity, ProtectedFiles};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{HashMap, hash_map::Entry},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(super) fn write(
    profile: &Path,
    name: &str,
    dest: &Path,
    protected_paths: Vec<PathBuf>,
    omit: impl Fn(&Path) -> bool,
) -> Result<tempfile::TempPath> {
    let parent = dest.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let archive = tempfile::NamedTempFile::new_in(parent).context("Could not write the profile archive")?;
    // The output can itself be inside the profile. Never read the file we are writing.
    let protected = ProtectedFiles::load(
        protected_paths.into_iter().chain([archive.path().to_owned()]),
    ).context("Could not identify files to leave out of the profile archive")?;
    let gzip = flate2::write::GzEncoder::new(archive.as_file(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gzip);
    append_members(
        &mut tar,
        profile,
        &mut PathBuf::from(name),
        &protected,
        &mut HashMap::new(),
        &|member| omit(member.strip_prefix(name).expect("archive members start with the profile name")),
    )?;
    tar.into_inner()?.finish()?;
    Ok(archive.into_temp_path())
}

fn append_members(
    tar: &mut tar::Builder<impl Write>,
    directory: &Path,
    member: &mut PathBuf,
    protected: &ProtectedFiles,
    hardlinks: &mut HashMap<FileIdentity, PathBuf>,
    omit: &impl Fn(&Path) -> bool,
) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        member.push(entry.file_name());
        if !omit(member) {
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                let mut header = member_header(&entry.metadata()?)?;
                tar.append_data(&mut header, member.as_path(), std::io::empty())?;
                append_members(tar, &path, member, protected, hardlinks, omit)?;
            } else if kind.is_file() {
                if let Some(mut candidate) = protected.open_candidate(&path)
                    .with_context(|| format!("Could not classify {}", path.display()))?
                {
                    let metadata = candidate.as_file_mut().metadata()?;
                    let first_member = candidate.hardlink_key(&metadata)?
                        .map(|key| hardlinks.entry(key));
                    let mut header = member_header(&metadata)?;
                    match first_member {
                        Some(Entry::Occupied(first)) => {
                            header.set_entry_type(tar::EntryType::Link);
                            header.set_size(0);
                            tar.append_link(&mut header, member.as_path(), first.get())?;
                        }
                        Some(Entry::Vacant(first)) => {
                            append_file_payload(
                                tar, &mut header, member, candidate.as_file_mut(), metadata.len(), &path,
                            )?;
                            first.insert(member.clone());
                        }
                        None => append_file_payload(
                            tar, &mut header, member, candidate.as_file_mut(), metadata.len(), &path,
                        )?,
                    }
                }
            } else if kind.is_symlink() && !protected.matches_symlink_target(&path) {
                // Keep the link itself for compatibility, never the contents of its target.
                let mut header = member_header(&fs::symlink_metadata(&path)?)?;
                tar.append_link(&mut header, member.as_path(), fs::read_link(&path)?)?;
            }
            // Special files cannot be restored as ordinary profile contents.
        }
        member.pop();
    }
    Ok(())
}

fn append_file_payload(
    tar: &mut tar::Builder<impl Write>,
    header: &mut tar::Header,
    member: &Path,
    file: &mut fs::File,
    size: u64,
    source: &Path,
) -> Result<()> {
    // Match the header even if a user file grows while it is being read.
    let mut contents = file.take(size);
    tar.append_data(header, member, &mut contents)?;
    ensure!(contents.limit() == 0, "{} shrank while writing the profile archive", source.display());
    Ok(())
}

fn member_header(metadata: &fs::Metadata) -> std::io::Result<tar::Header> {
    let modified = metadata.modified()?;
    let mut header = tar::Header::new_gnu();
    #[cfg(windows)]
    {
        // tar 0.4.46 subtracts the epoch as u64 in Complete mode. Populate the
        // other metadata without that subtraction, including Complete's read-only modes.
        header.set_metadata_in_mode(metadata, tar::HeaderMode::Deterministic);
        if metadata.permissions().readonly() {
            header.set_mode(if metadata.is_dir() { 0o555 } else { 0o444 });
        }
    }
    #[cfg(unix)]
    header.set_metadata(metadata);

    match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => header.set_mtime(elapsed.as_secs()),
        Err(before_epoch) => {
            let elapsed = before_epoch.duration();
            // Floor fractional seconds, then sign-extend GNU tar's 12-byte binary field.
            let seconds = -i128::from(elapsed.as_secs()) - i128::from(elapsed.subsec_nanos() != 0);
            header.as_old_mut().mtime.copy_from_slice(&seconds.to_be_bytes()[4..]);
        }
    }
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_archive_in_the_requested_destination_directory() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("work");
        let destination = root.path().join("backups");
        fs::create_dir(&profile).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(profile.join("notes.txt"), "ordinary notes").unwrap();

        let archive = write(&profile, "work", &destination.join("work.tar.gz"), Vec::new(), |_| false).unwrap();
        assert_eq!(archive.parent(), Some(destination.as_path()));
    }

    #[test]
    fn keeps_unicode_files_empty_directories_and_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("work");
        fs::create_dir_all(profile.join("notes/empty")).unwrap();
        fs::write(profile.join("notes/日本語.txt"), "ordinary text").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("notes", profile.join("folder-link")).unwrap();

        // A destination inside the profile must not add the temporary output to itself.
        let archive = write(&profile, "work", &profile.join("backup.tar.gz"), Vec::new(), |_| false).unwrap();
        let gzip = flate2::read::GzDecoder::new(fs::File::open(&archive).unwrap());
        let mut archive = tar::Archive::new(gzip);
        let mut paths = Vec::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().into_owned();
            match path.to_str().unwrap() {
                #[cfg(unix)]
                "work/folder-link" => {
                    assert!(entry.header().entry_type().is_symlink());
                    assert_eq!(entry.link_name().unwrap().as_deref(), Some(Path::new("notes")));
                }
                "work/notes" | "work/notes/empty" => assert!(entry.header().entry_type().is_dir()),
                "work/notes/日本語.txt" => {
                    let mut text = String::new();
                    entry.read_to_string(&mut text).unwrap();
                    assert_eq!(text, "ordinary text");
                }
                _ => panic!("unexpected archive member: {}", path.display()),
            }
            paths.push(path);
        }
        paths.sort();
        assert_eq!(paths, [
            #[cfg(unix)]
            PathBuf::from("work/folder-link"),
            PathBuf::from("work/notes"),
            PathBuf::from("work/notes/empty"),
            PathBuf::from("work/notes/日本語.txt"),
        ]);
    }

    #[test]
    fn writes_one_payload_per_hardlink_identity() {
        const TEXT: &str = "ordinary text";
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("work");
        fs::create_dir_all(profile.join("notes")).unwrap();
        fs::write(profile.join("notes/original.txt"), TEXT).unwrap();
        fs::hard_link(profile.join("notes/original.txt"), profile.join("alias.txt")).unwrap();
        fs::write(profile.join("independent.txt"), TEXT).unwrap();

        let backup = write(&profile, "work", &root.path().join("backup.tar.gz"), Vec::new(), |_| false).unwrap();
        let open_backup = || {
            tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(&backup).unwrap()))
        };
        let names = [
            Path::new("work/notes/original.txt"),
            Path::new("work/alias.txt"),
            Path::new("work/independent.txt"),
        ];
        let mut seen = [false; 3];
        let mut first_linked_name = None;
        for entry in open_backup().entries().unwrap() {
            let mut entry = entry.unwrap();
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                continue;
            }
            let path = entry.path().unwrap();
            let index = names.iter().position(|name| *name == path.as_ref())
                .unwrap_or_else(|| panic!("unexpected archive member: {}", path.display()));
            assert!(!seen[index], "duplicate archive member: {}", path.display());
            seen[index] = true;
            if index < 2 {
                if let Some(target) = first_linked_name {
                    assert!(kind.is_hard_link());
                    assert_eq!(entry.link_name().unwrap().as_deref(), Some(target));
                    assert_eq!(entry.header().size().unwrap(), 0);
                    assert_eq!(entry.read(&mut [0]).unwrap(), 0);
                    continue;
                }
                first_linked_name = Some(names[index]);
            }
            assert!(kind.is_file());
            assert!(entry.link_name().unwrap().is_none());
            assert_eq!(entry.header().size().unwrap(), TEXT.len() as u64);
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            assert_eq!(text, TEXT);
        }
        assert!(seen.into_iter().all(|present| present));

        let restored = tempfile::tempdir().unwrap();
        open_backup().unpack(restored.path()).unwrap();
        for name in names {
            assert_eq!(fs::read_to_string(restored.path().join(name)).unwrap(), TEXT);
        }
    }

    #[cfg(windows)]
    #[test]
    fn writes_signed_pre_epoch_mtimes_and_matches_windows_tar_extraction() {
        use std::{
            os::windows::fs::OpenOptionsExt,
            process::Command,
            time::{Duration, SystemTime, UNIX_EPOCH},
        };

        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("work");
        let file = Path::new("notes/old.txt");
        let dir = Path::new("notes");
        fs::create_dir_all(profile.join(dir)).unwrap();
        fs::write(profile.join(file), "ordinary text").unwrap();
        let times = [(file, -123_456_i64), (dir, -789_012)];
        for (path, seconds) in times {
            let mtime = UNIX_EPOCH - Duration::from_secs(seconds.unsigned_abs());
            let path = profile.join(path);
            fs::OpenOptions::new()
                .access_mode(0x0000_0100) // FILE_WRITE_ATTRIBUTES
                .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS (open a directory)
                .open(&path).unwrap()
                .set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
            assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), mtime);
        }

        let backup = write(&profile, "work", &root.path().join("backup.tar.gz"), Vec::new(), |_| false).unwrap();
        let gzip = flate2::read::GzDecoder::new(fs::File::open(&backup).unwrap());
        let mut parsed = tar::Archive::new(gzip);
        let mut checked = [false; 2];
        for entry in parsed.entries().unwrap() {
            let entry = entry.unwrap();
            let path = entry.path().unwrap();
            let relative = path.strip_prefix("work").unwrap();
            let index = times.iter().position(|(path, _)| *path == relative)
                .unwrap_or_else(|| panic!("unexpected archive member: {}", path.display()));
            assert!(!checked[index], "duplicate archive member: {}", path.display());
            checked[index] = true;
            let header = entry.header();
            // The tar reader decodes the low 64 bits. Inspect the high bytes as
            // well: unsigned base-256 wrapping would not encode the negative value.
            assert_eq!(header.as_gnu().unwrap().mtime[..4], [0xff; 4]);
            assert_eq!(header.mtime().unwrap() as i64, times[index].1, "{}", path.display());
        }
        assert_eq!(checked, [true; 2]);

        // Some Windows system tar versions record pre-1970 times correctly but
        // do not restore them, regardless of which tar encoding was used.
        let system_tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/tar.exe");
        let native = root.path().join("native.tar.gz");
        let output = Command::new(&system_tar)
            .arg("-czf").arg(&native).arg("-C").arg(root.path()).arg("work").output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let unpack = |archive: &Path| {
            let restored = tempfile::tempdir().unwrap();
            // The filesystem clock can be coarser than SystemTime::now().
            let tolerance = Duration::from_secs(2);
            let started = SystemTime::now() - tolerance;
            let output = Command::new(&system_tar)
                .arg("-xzf").arg(archive).arg("-C").arg(restored.path()).output().unwrap();
            let finished = SystemTime::now() + tolerance;
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            (restored, started..=finished)
        };
        let (native, native_window) = unpack(&native);
        let (restored, restored_window) = unpack(backup.as_ref());
        for unpacked in [&native, &restored] {
            assert_eq!(fs::read_to_string(unpacked.path().join("work").join(file)).unwrap(), "ordinary text");
        }
        for (path, _) in times {
            let native = fs::metadata(native.path().join("work").join(path)).unwrap().modified().unwrap();
            let restored = fs::metadata(restored.path().join("work").join(path)).unwrap().modified().unwrap();
            if native_window.contains(&native) {
                assert!(restored_window.contains(&restored), "expected extraction time for {}: {restored:?}", path.display());
            } else {
                assert_eq!(restored, native, "{}", path.display());
            }
        }
    }

    #[test]
    fn tar_timestamps_floor_fractions_and_encode_the_epoch_in_octal() {
        use std::time::{Duration, UNIX_EPOCH};

        let root = tempfile::tempdir().unwrap();
        let file = fs::File::create(root.path().join("notes.txt")).unwrap();
        let cases = [
            (UNIX_EPOCH - Duration::from_millis(1250), -2),
            (UNIX_EPOCH - Duration::from_secs(1), -1),
            (UNIX_EPOCH - Duration::from_millis(250), -1),
            (UNIX_EPOCH, 0),
            (UNIX_EPOCH + Duration::from_millis(1250), 1),
        ];
        for (modified, seconds) in cases {
            file.set_times(fs::FileTimes::new().set_modified(modified)).unwrap();
            let header = member_header(&file.metadata().unwrap()).unwrap();
            assert_eq!(header.mtime().unwrap() as i64, seconds);
            let bytes = header.as_gnu().unwrap().mtime;
            if seconds < 0 {
                assert_eq!(bytes[..4], [0xff; 4]);
            } else {
                let mut expected = tar::Header::new_gnu();
                expected.set_mtime(seconds as u64);
                assert_eq!(bytes, expected.as_gnu().unwrap().mtime);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn tar_header_preserves_the_windows_read_only_file_mode() {
        let root = tempfile::tempdir().unwrap();
        let file = fs::File::create(root.path().join("notes.txt")).unwrap();
        let original = file.metadata().unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        file.set_permissions(readonly).unwrap();
        let header = member_header(&file.metadata().unwrap()).unwrap();
        file.set_permissions(original).unwrap();
        assert_eq!(header.mode().unwrap(), 0o444);
    }

    #[cfg(unix)]
    #[test]
    fn preserves_pre_1970_mtime_on_unix() {
        use std::time::{Duration, UNIX_EPOCH};

        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("work");
        let file = Path::new("notes/old.txt");
        let dir = Path::new("notes");
        fs::create_dir_all(profile.join(dir)).unwrap();
        fs::write(profile.join(file), "ordinary text").unwrap();
        let times = [(file, -1_i64), (dir, -123_456_i64)];
        for (path, seconds) in times {
            let mtime = UNIX_EPOCH - Duration::from_secs(seconds.unsigned_abs());
            let full = profile.join(path);
            let f = fs::File::open(&full).unwrap();
            f.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
            assert_eq!(fs::metadata(&full).unwrap().modified().unwrap(), mtime);
        }

        let backup = write(&profile, "work", &root.path().join("backup.tar.gz"), Vec::new(), |_| false).unwrap();
        let gzip = flate2::read::GzDecoder::new(fs::File::open(&backup).unwrap());
        let mut parsed = tar::Archive::new(gzip);
        let mut checked = [false; 2];
        for entry in parsed.entries().unwrap() {
            let entry = entry.unwrap();
            let path = entry.path().unwrap();
            let relative = path.strip_prefix("work").unwrap();
            let index = times.iter().position(|(path, _)| *path == relative)
                .unwrap_or_else(|| panic!("unexpected archive member: {}", path.display()));
            assert!(!checked[index], "duplicate archive member: {}", path.display());
            checked[index] = true;
            let header = entry.header();
            assert_eq!(header.as_gnu().unwrap().mtime[..4], [0xff; 4]);
            assert_eq!(header.mtime().unwrap() as i64, times[index].1, "{}", path.display());
        }
        assert_eq!(checked, [true; 2]);
    }
}
