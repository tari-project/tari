// Copyright 2020. The Tari Project
//
// Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
// following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
// disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
// following disclaimer in the documentation and/or other materials provided with the distribution.
//
// 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
// products derived from this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
// INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use std::{
    fs,
    io::{self, Read},
    iter,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use log::*;
use serde::{Serialize, de::DeserializeOwned};
use tari_common::{
    configuration::bootstrap::{prompt, prompt_default_yes_on_eof},
    dir_utils::{absolute_path, create_private_dir_all},
    exit_codes::{ExitCode, ExitError},
};
use tari_comms::{
    NodeIdentity,
    multiaddr::{Multiaddr, Protocol},
    peer_manager::{NodeId, PeerFeatures},
    tor::TorIdentity,
    types::CommsPublicKey,
};
use tari_p2p::TransportType;
use tari_utilities::hex::Hex;
use zeroize::Zeroizing;

pub const LOG_TARGET: &str = "minotari_application";

/// Permission bits of a newly written identity file.
#[cfg(target_family = "unix")]
const IDENTITY_FILE_MODE: u32 = 0o600;

/// Loads the node identity, or creates a new one if create_id is true
///
/// ## Parameters
/// - `identity_file` - Reference to file path
/// - `public_address` - Network address of the base node
/// - `create_id` - Only applies if the identity_file does not exist or is malformed. If true, a new identity will be
///   created, otherwise the user will be prompted to create a new ID
/// - `peer_features` - Enables features of the base node
/// - `persist` - If false the identity file is never written: a missing or unreadable identity is an error, and a
///   signature or address change is kept in memory only. Lets another process share a running node's identity file.
///
/// # Return
/// A NodeIdentity wrapped in an atomic reference counter on success, the exit code indicating the reason on failure
pub fn setup_node_identity<P: AsRef<Path>>(
    identity_file: P,
    public_addresses: Vec<Multiaddr>,
    create_id: bool,
    peer_features: PeerFeatures,
    transport_type: TransportType,
    persist: bool,
) -> Result<Arc<NodeIdentity>, ExitError> {
    setup_node_identity_with_prompts(
        identity_file,
        public_addresses,
        create_id,
        peer_features,
        transport_type,
        persist,
        prompt_default_yes_on_eof,
        prompt,
    )
}

fn setup_node_identity_with_prompts<P, FMissing, FCorrupt>(
    identity_file: P,
    public_addresses: Vec<Multiaddr>,
    create_id: bool,
    peer_features: PeerFeatures,
    transport_type: TransportType,
    persist: bool,
    prompt_missing: FMissing,
    prompt_corrupt: FCorrupt,
) -> Result<Arc<NodeIdentity>, ExitError>
where
    P: AsRef<Path>,
    FMissing: FnOnce(&str) -> bool,
    FCorrupt: FnOnce(&str) -> bool,
{
    match load_node_identity(&identity_file, transport_type, persist) {
        Ok(mut id) => {
            id.set_peer_features(peer_features);
            apply_configured_addresses(&id, identity_file.as_ref(), public_addresses, transport_type, persist);
            Ok(Arc::new(id))
        },
        Err(IdentityError::InvalidPermissions) => Err(invalid_permissions_error(
            identity_file.as_ref(),
            if persist {
                "a new one will be created on next start"
            } else {
                "start the base node so it creates a new one"
            },
        )),
        Err(e @ (IdentityError::HardLinked(_) | IdentityError::WrongOwner { .. })) => {
            let msg = format!(
                "Node identity file '{}' cannot be trusted: {e}",
                identity_file.as_ref().display()
            );
            error!(target: LOG_TARGET, "{msg}");
            Err(ExitError::new(ExitCode::ConfigError, msg))
        },
        Err(IdentityError::NotFile) => {
            let msg = format!(
                "Node identity path '{}' is not a regular file.",
                identity_file.as_ref().display()
            );
            error!(target: LOG_TARGET, "{msg}");
            Err(ExitError::new(ExitCode::ConfigError, msg))
        },
        Err(e @ (IdentityError::ReadOnly(_) | IdentityError::PersistFailed { .. })) => {
            error!(target: LOG_TARGET, "{e}");
            Err(ExitError::new(ExitCode::ConfigError, e))
        },
        // Not evidence of a bad file (e.g. EIO or EMFILE), so the identity must never be backed up and replaced.
        Err(e @ IdentityError::Io(_)) => {
            let msg = format!(
                "Node identity file '{}' could not be read ({e}); it will not be replaced.",
                identity_file.as_ref().display()
            );
            error!(target: LOG_TARGET, "{msg}");
            Err(ExitError::new(ExitCode::ConfigError, msg))
        },
        Err(e @ (IdentityError::NotFound | IdentityError::Malformed { .. })) if !persist => {
            let msg = format!(
                "Node identity file '{}' could not be loaded ({e}) and will not be created or replaced by this \
                 process.",
                identity_file.as_ref().display()
            );
            error!(target: LOG_TARGET, "{msg}");
            Err(ExitError::new(ExitCode::ConfigError, msg))
        },
        Err(e @ IdentityError::Malformed { .. }) if is_identity_file_read_only(identity_file.as_ref()) => {
            let msg = format!(
                "Node identity file '{}' is read-only and could not be loaded ({e}); it will not be replaced.",
                identity_file.as_ref().display()
            );
            error!(target: LOG_TARGET, "{msg}");
            Err(ExitError::new(ExitCode::ConfigError, msg))
        },
        Err(e @ (IdentityError::PublicKeyMismatch | IdentityError::NodeIdMismatch)) => {
            let msg = format!(
                "Node identity file '{}' is inconsistent ({e}); refusing to replace the existing secret key.",
                identity_file.as_ref().display()
            );
            error!(target: LOG_TARGET, "{msg}");
            Err(ExitError::new(ExitCode::ConfigError, msg))
        },
        Err(e @ (IdentityError::NotFound | IdentityError::Malformed { .. })) => recover_or_create_node_identity(
            identity_file.as_ref(),
            public_addresses,
            create_id,
            peer_features,
            transport_type,
            &e,
            prompt_missing,
            prompt_corrupt,
        ),
    }
}

fn apply_configured_addresses(
    id: &NodeIdentity,
    identity_file: &Path,
    public_addresses: Vec<Multiaddr>,
    transport_type: TransportType,
    persist: bool,
) {
    // Filter and deduplicate addresses based on transport type
    let mut filtered_addresses = Vec::new();
    for addr in filter_addresses_for_transport(public_addresses, transport_type) {
        if !filtered_addresses.contains(&addr) {
            filtered_addresses.push(addr);
        }
    }
    let persisted_addresses = id.public_addresses();
    if transport_type != TransportType::Tcp {
        for addr in &persisted_addresses {
            if is_onion(addr) && !filtered_addresses.contains(addr) {
                filtered_addresses.push(addr.clone());
            }
        }
    }
    let dropped: Vec<&Multiaddr> = persisted_addresses
        .iter()
        .filter(|addr| !filtered_addresses.contains(addr))
        .collect();
    if persist && transport_type != TransportType::Tcp && is_identity_file_read_only(identity_file) {
        if !dropped.is_empty() {
            warn!(
                target: LOG_TARGET,
                "Node identity file '{}' cannot be written; keeping unconfigured public addresses {dropped:?} (new \
                 configured addresses also cannot be persisted while read-only). Make the file and its directory \
                 writable once or add the addresses to p2p.public_addresses.",
                identity_file.display(),
            );
        }
        for addr in filtered_addresses {
            id.add_public_address(addr);
        }
    } else {
        if !dropped.is_empty() {
            warn!(
                target: LOG_TARGET,
                "Dropping persisted public addresses not listed in p2p.public_addresses: {dropped:?}. Add them to \
                 p2p.public_addresses to keep advertising them."
            );
        }
        id.set_public_addresses(filtered_addresses);
    }
}

fn recover_or_create_node_identity<FMissing, FCorrupt>(
    identity_file: &Path,
    public_addresses: Vec<Multiaddr>,
    create_id: bool,
    peer_features: PeerFeatures,
    transport_type: TransportType,
    load_err: &IdentityError,
    prompt_missing: FMissing,
    prompt_corrupt: FCorrupt,
) -> Result<Arc<NodeIdentity>, ExitError>
where
    FMissing: FnOnce(&str) -> bool,
    FCorrupt: FnOnce(&str) -> bool,
{
    let is_missing = matches!(load_err, IdentityError::NotFound);
    if !create_id {
        let response = if is_missing {
            prompt_missing("Node identity does not exist.\nWould you like to create one (Y/n)?")
        } else {
            prompt_corrupt(
                "Node identity could not be loaded.\nWould you like to back it up and create a new one (y/N)?",
            )
        };
        if !response {
            error!(
                target: LOG_TARGET,
                "Node identity not found. {load_err}. You can update the configuration file to point to a valid node \
                 identity file, or re-run the node and create a new one."
            );
            return Err(ExitError::new(
                ExitCode::ConfigError,
                format!(
                    "Node identity information not found. {load_err}. You can update the configuration file to point \
                     to a valid node identity file, or re-run the node to create a new one"
                ),
            ));
        };
    }

    let backup_path = if is_missing {
        None
    } else {
        let backup = backup_identity_file(identity_file).map_err(|(backup, rename_err)| {
            error!(
                target: LOG_TARGET,
                "Could not back up existing node identity file '{}' to '{}' (note: backing up an existing \
                 identity requires a filesystem that supports hard links): {rename_err}",
                identity_file.display(),
                backup.display(),
            );
            ExitError::new(
                ExitCode::ConfigError,
                format!(
                    "Could not back up existing node identity file '{}' to '{}' (note: backing up an existing \
                     identity requires a filesystem that supports hard links): {rename_err}",
                    identity_file.display(),
                    backup.display(),
                ),
            )
        })?;
        Some(backup)
    };

    let filtered_addresses = filter_addresses_for_transport(public_addresses, transport_type);
    match create_new_node_identity(identity_file, filtered_addresses, peer_features) {
        Ok(id) => {
            if let Some(backup) = backup_path {
                error!(
                    target: LOG_TARGET,
                    "Failed to load node identity ({load_err}); backed up existing file to {} and created new node \
                     identity [{}] with public key {} at {}.",
                    backup.display(),
                    id.node_id(),
                    id.public_key(),
                    identity_file.display(),
                );
            } else {
                debug!(target: LOG_TARGET, "Existing node id not found. {load_err}. Creating new ID");
                info!(
                    target: LOG_TARGET,
                    "New node identity [{}] with public key {} has been created at {}.",
                    id.node_id(),
                    id.public_key(),
                    identity_file.to_str().unwrap_or("?"),
                );
            }
            Ok(Arc::new(id))
        },
        Err(e) => {
            error!(target: LOG_TARGET, "Could not create new node id. {e}.");
            Err(ExitError::new(
                ExitCode::ConfigError,
                format!("Could not create new node id. {e}."),
            ))
        },
    }
}

/// Tries to construct a node identity by loading the secret key and other metadata from disk and calculating the
/// missing fields from that information.
///
/// ## Parameters
/// `path` - Reference to a path
///
/// ## Returns
/// Result containing a NodeIdentity on success, string indicates the reason on failure
fn load_node_identity<P: AsRef<Path>>(
    path: P,
    transport_type: TransportType,
    persist: bool,
) -> Result<NodeIdentity, IdentityError> {
    let id_str = read_identity_file(path.as_ref(), persist)?;
    let id = json5::from_str::<NodeIdentity>(&id_str)?;

    let expected_public_key = CommsPublicKey::from_secret_key(id.secret_key());
    if id.public_key() != &expected_public_key {
        return Err(IdentityError::PublicKeyMismatch);
    }

    let expected_node_id = NodeId::from_key(&expected_public_key);
    if id.node_id() != &expected_node_id {
        return Err(IdentityError::NodeIdMismatch);
    }

    let signature_is_valid = id.identity_signature_read().as_ref().is_some_and(|signature| {
        signature
            .verify(id.public_key(), id.features(), &id.public_addresses())
            .is_ok()
    });
    // Only a missing or invalid signature is written back, so an unchanged file is never rewritten on the read path.
    let changed = !signature_is_valid;
    if !signature_is_valid {
        warn!(
            target: LOG_TARGET,
            "Node identity file '{}' has a missing or invalid signature; replacing the signature while preserving the secret key",
            path.as_ref().display()
        );
        id.sign();
    }
    if persist && changed {
        // Never let a save failure reach the caller as a load error, which would back up and replace a good identity.
        save_as_json(&path, &id).map_err(|e| match e {
            e @ IdentityError::ReadOnly(_) => e,
            IdentityError::Io(source) => IdentityError::PersistFailed {
                path: path.as_ref().to_path_buf(),
                source,
            },
            e => IdentityError::PersistFailed {
                path: path.as_ref().to_path_buf(),
                source: io::Error::other(e),
            },
        })?;
    }

    let id = if transport_type == TransportType::Tcp {
        let current_addresses = id.public_addresses();
        debug!(
            target: LOG_TARGET,
            "Filtering addresses for TCP transport. Current addresses: {:?}",
            current_addresses
        );
        // For TCP transport remove all onion addresses in memory only
        let filtered_addresses: Vec<Multiaddr> = current_addresses.into_iter().filter(|addr| !is_onion(addr)).collect();
        debug!(
            target: LOG_TARGET,
            "After filtering for TCP transport, {} addresses remain: {:?}",
            filtered_addresses.len(),
            filtered_addresses
        );
        id.set_public_addresses(filtered_addresses);
        id
    } else {
        id
    };

    info!(
        target: LOG_TARGET,
        "Node ID loaded with public key {} and Node id {}",
        id.public_key().to_hex(),
        id.node_id().to_hex()
    );
    Ok(id)
}

fn is_onion(addr: &Multiaddr) -> bool {
    addr.iter().any(|p| matches!(p, Protocol::Onion3(_)))
}

/// Replaces any onion address in `addresses` with `onion`, so a rotated Tor identity stops advertising the old one.
pub fn with_onion_address(addresses: Vec<Multiaddr>, onion: Multiaddr) -> Vec<Multiaddr> {
    addresses
        .into_iter()
        .filter(|addr| !is_onion(addr))
        .chain(iter::once(onion))
        .collect()
}

/// Filter configured addresses based on transport type
fn filter_addresses_for_transport(addresses: Vec<Multiaddr>, transport_type: TransportType) -> Vec<Multiaddr> {
    // TCP has no onion address, and with a hidden service Tor supplies the only one.
    if transport_type == TransportType::Tcp || transport_type.uses_tor_hidden_service() {
        let filtered: Vec<Multiaddr> = addresses.into_iter().filter(|addr| !is_onion(addr)).collect();
        debug!(
            target: LOG_TARGET,
            "Filtered onion addresses for {:?} transport: {:?}",
            transport_type,
            filtered
        );
        filtered
    } else {
        debug!(
            target: LOG_TARGET,
            "No filtering for {:?} transport, keeping all {} addresses",
            transport_type,
            addresses.len()
        );
        addresses
    }
}

/// Create a new node id and save it to disk
///
/// ## Parameters
/// `path` - Reference to path to save the file
/// `public_addr` - Network address of the base node
/// `peer_features` - The features enabled for the base node
///
/// ## Returns
/// Result containing the node identity, string will indicate reason on error
fn create_new_node_identity<P: AsRef<Path>>(
    path: P,
    public_addresses: Vec<Multiaddr>,
    features: PeerFeatures,
) -> Result<NodeIdentity, IdentityError> {
    let node_identity = NodeIdentity::random_multiple_addresses(&mut rand::rng(), public_addresses, features);
    save_as_json(&path, &node_identity)?;
    Ok(node_identity)
}

/// Loads the node identity from json at the given path
///
/// ## Parameters
/// `path` - Path to file from which to load the node identity
/// `persist` - Whether this process writes the file later, which allows it to tighten the directory's permissions
///
/// ## Returns
/// Result containing an object on success, string will indicate reason on error
pub fn load_from_json<P: AsRef<Path>, T: DeserializeOwned>(path: P, persist: bool) -> Result<Option<T>, IdentityError> {
    let contents = match read_identity_file(path.as_ref(), persist) {
        Err(IdentityError::NotFound) => return Ok(None),
        contents => contents?,
    };
    let object = json5::from_str(&contents)?;
    Ok(Some(object))
}

/// Attempts to load the TorIdentity from the JSON file at the given path.
///
/// ## Parameters
/// `path` - Path to the `TorIdentity` JSON file
/// `persist` - Whether this process saves the Tor identity later, which allows it to tighten the directory's
///   permissions
///
/// ## Returns
/// The deserialized `TorIdentity` struct. Returns an Ok(None) if the path does not exist, the exit code indicating the
/// reason on failure.
pub fn load_tor_identity<P: AsRef<Path>>(path: P, persist: bool) -> Result<Option<TorIdentity>, ExitError> {
    // Without a saved identity Tor creates a new onion service; if its directory would refuse the save, the onion
    // address would silently change on every start.
    let identity = load_from_json::<_, TorIdentity>(&path, persist).and_then(|identity| {
        if identity.is_none() && identity_dir(path.as_ref()).exists() {
            check_identity_dir(path.as_ref(), persist)?;
        }
        Ok(identity)
    });
    match identity {
        Ok(identity) => {
            if let Some(id) = &identity {
                info!(target: LOG_TARGET, "Tor identity loaded with onion service id {:?}", id.service_id);
            }
            Ok(identity)
        },
        Err(IdentityError::InvalidPermissions) => Err(invalid_permissions_error(
            path.as_ref(),
            if persist {
                "a new one, with a new onion address, will be created on next start"
            } else {
                "start the base node so it creates a new one, with a new onion address"
            },
        )),
        Err(e) => Err(ExitError::new(
            ExitCode::ConfigError,
            format!(
                "Could not load Tor identity from {}: {e}",
                path.as_ref().to_string_lossy()
            ),
        )),
    }
}

/// Builds a candidate backup path `<name>.<unix-timestamp>.bak` (or `<name>.<unix-timestamp>.<attempt>.bak` when an
/// earlier backup from the same second already exists) in the same directory as `path`.
fn backup_identity_path_candidate(path: &Path, timestamp: u64, attempt: u32) -> PathBuf {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_else(|| "identity.json".into());
    if attempt == 0 {
        path.with_file_name(format!("{file_name}.{timestamp}.bak"))
    } else {
        path.with_file_name(format!("{file_name}.{timestamp}.{attempt}.bak"))
    }
}

/// Moves `path` to a new `<name>.<unix-timestamp>[.<attempt>].bak` file in the same directory without overwriting any
/// existing backup file.
fn backup_identity_file(path: &Path) -> Result<PathBuf, (PathBuf, io::Error)> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    for attempt in 0..=u32::MAX {
        let candidate = backup_identity_path_candidate(path, timestamp, attempt);
        match move_file_no_overwrite(path, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err((candidate, err)),
        }
    }
    let fallback = backup_identity_path_candidate(path, timestamp, u32::MAX);
    Err((
        fallback,
        io::Error::new(io::ErrorKind::AlreadyExists, "exhausted backup filename attempts"),
    ))
}

#[cfg(target_family = "unix")]
fn move_file_no_overwrite(src: &Path, dst: &Path) -> io::Result<()> {
    // `hard_link` atomically fails with `AlreadyExists` if `dst` already exists, never overwriting an earlier backup.
    fs::hard_link(src, dst)?;
    if let Err(err) = fs::remove_file(src) {
        let _unused = fs::remove_file(dst);
        return Err(err);
    }
    Ok(())
}

#[cfg(target_family = "windows")]
fn move_file_no_overwrite(src: &Path, dst: &Path) -> io::Result<()> {
    if dst.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "backup file already exists",
        ));
    }
    fs::rename(src, dst)
}

/// The error returned when an identity file is readable by users other than its owner. Its key may already have been
/// read, so moving the file aside comes first; `recreated` describes what happens after the user does.
fn invalid_permissions_error(path: &Path, recreated: &str) -> ExitError {
    ExitError::new(
        ExitCode::ConfigError,
        format!(
            "{path} is readable by users other than its owner, so its secret key may have been read by them. Move the \
             identity file aside and {recreated}. Only if you are sure the file was never exposed, restrict it \
             instead with `chmod 600 {path}` or `chmod 400 {path}`.",
            path = path.to_string_lossy()
        ),
    )
}

/// Serializes an object to JSON5 wrapped in Zeroizing<String>
pub fn serialize_to_json<T: Serialize>(object: &T) -> Result<Zeroizing<String>, IdentityError> {
    let json = Zeroizing::new(json5::to_string(object)?);
    Ok(json)
}

/// Saves the identity as json at a given path with 0600 file permissions (UNIX-only), creating it if it does not
/// already exist. The directory is created 0700 if missing, and an existing one is checked as on load.
/// An existing file must pass the same owner and hard link checks as on load. A symlinked identity is updated at its
/// target, so the link stays in place (UNIX-only). A file that already holds
/// exactly these contents is left untouched, and a read-only file is never replaced (`IdentityError::ReadOnly`).
///
/// ## Parameters
/// `path` - Path to save the file
/// `object` - Data to be saved
///
/// ## Returns
/// Result to check if successful or not, string will indicate reason on error
pub fn save_as_json<P: AsRef<Path>, T: Serialize>(path: P, object: &T) -> Result<(), IdentityError> {
    // Writers in this process (e.g. the node's Tor callback and bootstrap) share the per-process temp name, so take
    // turns.
    // Serializing inside the lock means a stale snapshot can never overwrite a newer one.
    // No cross-process lock: other processes (minotari_peer_sync) load without persisting.
    static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let json = serialize_to_json(object)?;
    let read_only = || IdentityError::ReadOnly(path.as_ref().to_path_buf());
    let real_path = resolve_symlinks(path.as_ref())?;
    let path = real_path.as_path();
    create_private_dir_all(identity_dir(path))?;
    check_identity_dir(path, true)?;
    const COMMENT_HEADER: &[u8] =
        b"// This file is generated by the Minotari base node. Any changes will be overwritten.\n";
    match open_identity_file(path) {
        Err(IdentityError::NotFound) => {},
        Err(e) => return Err(e),
        Ok((mut file, metadata)) => {
            let mut existing = Zeroizing::new(Vec::new());
            if file.read_to_end(&mut existing).is_ok() && existing.strip_prefix(COMMENT_HEADER) == Some(json.as_bytes())
            {
                return Ok(());
            }
            if metadata.permissions().readonly() {
                return Err(read_only());
            }
        },
    }
    write_identity_file(path, COMMENT_HEADER, json.as_bytes()).map_err(|e| {
        if is_read_only_mount_error(&e) {
            read_only()
        } else {
            e.into()
        }
    })?;
    Ok(())
}

/// A read-only filesystem, or a target that is itself a mount point (a single-file bind mount, read-only or read-write)
/// and so cannot be replaced atomically, counts as a read-only identity; an unwritable directory is a real persist
/// failure.
fn is_read_only_mount_error(err: &io::Error) -> bool {
    // EBUSY: the target is a mount point (a single-file bind mount), which a rename cannot replace.
    matches!(
        err.kind(),
        io::ErrorKind::ReadOnlyFilesystem | io::ErrorKind::ResourceBusy
    )
}

/// The file a symlink at `path` finally points to, even if that file does not exist yet (e.g. a secrets directory
/// populated on first start), so a save writes next to the real file instead of replacing the link. Any other path is
/// returned unchanged.
#[cfg(target_family = "unix")]
fn resolve_symlinks(path: &Path) -> io::Result<PathBuf> {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Ok(path.to_path_buf());
    }
    match fs::canonicalize(path) {
        Ok(real) => Ok(real),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let mut path = path.to_path_buf();
            // Bounded like the kernel's own symlink limit, so a link cycle cannot spin forever.
            for _ in 0..40 {
                if !fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                    return Ok(path);
                }
                let target = fs::read_link(&path)?;
                path = path.parent().unwrap_or(Path::new("")).join(target);
            }
            Err(io::Error::other(format!(
                "too many levels of symbolic links at '{}'",
                path.display()
            )))
        },
        Err(err) => Err(err),
    }
}

#[cfg(target_family = "windows")]
fn resolve_symlinks(path: &Path) -> io::Result<PathBuf> {
    Ok(path.to_path_buf())
}

/// The directory holding the identity file at `path`.
fn identity_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

#[cfg(target_family = "unix")]
fn identity_temp_path(path: &Path, pid: u32) -> PathBuf {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{pid}.tmp"));
    PathBuf::from(tmp)
}

/// Writes the identity file by writing and syncing `<name>.<pid>.tmp` and renaming it over `path`, so a crash at any
/// point leaves either the old or the new file, never a partial one, and concurrent processes never clobber each
/// other's temporary file. `save_as_json` has already resolved a symlink at `path`, so the rename never replaces the
/// link. Only mode 0600 carries over to the new inode: SELinux/AppArmor labels, POSIX ACLs and other xattrs on the old
/// file are lost, and an immutable (`chattr +i`) file makes the rename fail.
#[cfg(target_family = "unix")]
fn write_identity_file(path: &Path, header: &[u8], contents: &[u8]) -> io::Result<()> {
    let tmp = write_identity_temp_file(path, header, contents)?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _unused = fs::remove_file(&tmp);
        return Err(err);
    }
    // The new file is already in place, so failing to sync the directory must not be reported as a failed save.
    let dir = identity_dir(path);
    if let Err(err) = fs::File::open(dir).and_then(|d| d.sync_all()) {
        warn!(target: LOG_TARGET, "Could not sync directory '{}' after writing the identity file: {err}", dir.display());
    }
    Ok(())
}

/// Writes and syncs `<path>.<pid>.tmp` with 0600 permissions and returns its path. The permissions are applied before
/// any contents are written, so the secret is never readable by other users.
#[cfg(target_family = "unix")]
fn write_identity_temp_file(path: &Path, header: &[u8], contents: &[u8]) -> io::Result<PathBuf> {
    use std::{
        io::Write,
        os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    };
    let tmp = identity_temp_path(path, std::process::id());
    // A temp file left by a crashed write would make `create_new` fail forever; it is never the live identity.
    match fs::remove_file(&tmp) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {},
    }
    // `create_new` refuses to follow a symlink planted at the temp path.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(IDENTITY_FILE_MODE)
        .open(&tmp)?;
    let result = (|| {
        // `mode()` is reduced by the umask, so set the exact permissions while the file is still empty.
        file.set_permissions(fs::Permissions::from_mode(IDENTITY_FILE_MODE))?;
        // A fixed-mode filesystem (e.g. CIFS without Unix extensions) accepts the chmod without applying it.
        if file.metadata()?.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "the filesystem holding '{}' did not apply owner-only permissions",
                    tmp.display()
                ),
            ));
        }
        // The rename installs a new inode, so when root (e.g. via sudo) rewrites another user's identity, keep that
        // owner or the user's own node could no longer read it.
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 &&
            let Ok(existing) = fs::metadata(path) &&
            existing.uid() != 0
        {
            std::os::unix::fs::fchown(&file, Some(existing.uid()), Some(existing.gid()))?;
        }
        file.write_all(header)?;
        file.write_all(contents)?;
        file.sync_all()
    })();
    if let Err(err) = result {
        let _unused = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(tmp)
}

#[cfg(target_family = "windows")]
fn write_identity_file(path: &Path, header: &[u8], contents: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut file = fs::File::create(path)?;
    file.write_all(header)?;
    file.write_all(contents)?;
    Ok(())
}

/// Reads the identity file after checking, on the open file, that only its owner can read or replace it. `tighten`
/// allows the directory's permissions to be tightened (see [`check_identity_dir`]).
fn read_identity_file(path: &Path, tighten: bool) -> Result<Zeroizing<String>, IdentityError> {
    let (mut file, metadata) = open_identity_file(path)?;
    check_owner_only_mode(&metadata)?;
    check_identity_dir(path, tighten)?;
    let mut contents = Zeroizing::new(String::new());
    file.read_to_string(&mut contents).map_err(|err| match err.kind() {
        // Content that is not UTF-8 is a corrupt file, not a failure to read it.
        io::ErrorKind::InvalidData => IdentityError::Malformed { line: 0, column: 0 },
        _ => err.into(),
    })?;
    Ok(contents)
}

/// Opens the identity file, following symlinks, and checks the open file, so the file checked is the one read: a
/// regular file owned by this user or root (any owner when running as root) with no other hard links (another name
/// for it could be swapped or written by whoever controls that name).
#[cfg(target_family = "unix")]
fn open_identity_file(path: &Path) -> Result<(fs::File, fs::Metadata), IdentityError> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    // SAFETY: geteuid has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    // O_NONBLOCK keeps a FIFO planted at the path from blocking the open; it has no effect on regular files.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                return IdentityError::NotFound;
            }
            // A file this user cannot read must be refused, not reported as an I/O error that gets it replaced.
            let denied = err.kind() == io::ErrorKind::PermissionDenied;
            match fs::metadata(path) {
                Ok(m) if denied && !owner_trusted(m.uid(), euid) => IdentityError::WrongOwner { owner: m.uid(), euid },
                // e.g. a Unix socket, which cannot be opened at all
                Ok(m) if !m.is_file() => IdentityError::NotFile,
                Ok(_) if denied => IdentityError::InvalidPermissions,
                _ => err.into(),
            }
        })?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(IdentityError::NotFile);
    }
    if !owner_trusted(metadata.uid(), euid) {
        return Err(IdentityError::WrongOwner {
            owner: metadata.uid(),
            euid,
        });
    }
    // 0 links means a concurrent save renamed a new file over the path after the open: the inode is complete and is
    // never written through, so only another live name is refused.
    if metadata.nlink() > 1 {
        return Err(IdentityError::HardLinked(path.to_path_buf()));
    }
    Ok((file, metadata))
}

#[cfg(target_family = "windows")]
fn open_identity_file(path: &Path) -> Result<(fs::File, fs::Metadata), IdentityError> {
    static WARN_ONCE: std::sync::Once = std::sync::Once::new();
    WARN_ONCE.call_once(|| {
        warn!(target: LOG_TARGET, "Identity file permissions are not enforced on this platform");
    });
    let metadata = fs::metadata(path).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => IdentityError::NotFound,
        _ => err.into(),
    })?;
    if !metadata.is_file() {
        return Err(IdentityError::NotFile);
    }
    Ok((fs::File::open(path)?, metadata))
}

/// Accepts any owner-only mode, including a read-only 0400 file the operator never wants rewritten.
#[cfg(target_family = "unix")]
fn check_owner_only_mode(metadata: &fs::Metadata) -> Result<(), IdentityError> {
    use std::os::unix::fs::MetadataExt;
    if metadata.mode() & 0o077 != 0 {
        return Err(IdentityError::InvalidPermissions);
    }
    Ok(())
}

#[cfg(target_family = "windows")]
fn check_owner_only_mode(_: &fs::Metadata) -> Result<(), IdentityError> {
    Ok(())
}

/// Another user able to write the identity file's directory could replace the file or plant a symlink or hard link
/// in its place. With `tighten` (only for a process that writes the identity), a directory owned by this user is
/// made owner-only (0700, keeping setgid and sticky bits where allowed). Otherwise, or if that fails (e.g. a fixed-mode
/// filesystem), a directory that is not owned by this user or root, or that others can write, is only warned about so
/// existing shared setups keep starting. For a symlinked identity the directory of the link's target is checked.
#[cfg(target_family = "unix")]
fn check_identity_dir(path: &Path, tighten: bool) -> Result<(), IdentityError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let real_path = resolve_symlinks(path)?;
    let dir = identity_dir(&real_path);
    let mut metadata = fs::metadata(dir)?;
    let original_mode = metadata.mode() & 0o7777;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    if tighten && metadata.uid() == euid && original_mode & 0o077 != 0 {
        // Keep setgid and sticky bits; only the group and other permissions are removed.
        let tightened = original_mode & !0o077 | 0o700;
        // macOS/BSD refuse to keep setgid unless the user is in the directory's group, so fall back to plain 0700.
        match fs::set_permissions(dir, fs::Permissions::from_mode(tightened))
            .or_else(|_| fs::set_permissions(dir, fs::Permissions::from_mode(0o700)))
            .and_then(|()| fs::metadata(dir))
        {
            Ok(m) if m.mode() & 0o077 == 0 => {
                if original_mode & 0o022 == 0 {
                    warn!(target: LOG_TARGET, "Made identity directory '{}' owner-only (0700)", dir.display());
                } else {
                    warn!(
                        target: LOG_TARGET,
                        "Identity directory '{}' was writable by group or others (mode {original_mode:04o}) and has \
                         been made owner-only (0700); its contents may have been changed by another user - verify that the \
                         identity files in it are the ones you expect.",
                        dir.display()
                    );
                }
                return Ok(());
            },
            Ok(m) => metadata = m,
            Err(_) => {},
        }
    }
    let mode = metadata.mode() & 0o7777;
    let acceptable = dir_acceptable(metadata.uid(), mode, euid);
    // Logged once per directory and kind: the directory is checked on every load and save, and a directory that
    // becomes writable by others must still be reported after an earlier "listable" warning.
    static WARNED: std::sync::Mutex<Vec<(PathBuf, bool)>> = std::sync::Mutex::new(Vec::new());
    if !acceptable || mode & 0o077 != 0 {
        let mut warned = WARNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !warned.iter().any(|(d, a)| d == dir && *a == acceptable) {
            warned.push((dir.to_path_buf(), acceptable));
            if acceptable {
                warn!(
                    target: LOG_TARGET,
                    "Identity directory '{}' (mode {mode:04o}) can be listed by group or others and was left \
                     unchanged; to silence this, {}",
                    dir.display(),
                    dir_fix_hint(dir, euid)
                );
            } else {
                warn!(target: LOG_TARGET, "{}", insecure_dir_warning(dir, metadata.uid(), mode, euid));
            }
        }
    }
    Ok(())
}

/// Warning for an identity directory another user can write, who could replace or plant the identity files in it.
fn insecure_dir_warning(dir: &Path, owner: u32, mode: u32, euid: u32) -> String {
    format!(
        "Identity directory '{}' (owner uid {owner}, mode {mode:04o}) can be written by another user, who could \
         replace the identity files in it: check that they are yours (or delete them so new ones are created), then {}",
        dir.display(),
        dir_fix_hint(dir, euid)
    )
}

/// How to make an identity directory private without handing a shared directory (e.g. `/opt`) to the node user.
fn dir_fix_hint(dir: &Path, euid: u32) -> String {
    format!(
        "as the node user, `mkdir -m 700 <new dir>`, move the identity files there and point `identity_file` / \
         `tor_identity_file` at it, or if '{dir}' is dedicated to this node, run `chown {euid} '{dir}' && chmod 700 \
         '{dir}'` as root",
        // The kernel resolved `..` after any symlink, so name the directory it actually checked.
        dir = fs::canonicalize(dir).unwrap_or_else(|_| absolute_path(dir)).display()
    )
}

/// Whether an identity directory left with this owner and mode (after any tightening) is safe: owned by a trusted
/// user (see [`owner_trusted`]), and not writable by group or others.
#[cfg(target_family = "unix")]
fn dir_acceptable(owner: u32, mode: u32, euid: u32) -> bool {
    owner_trusted(owner, euid) && mode & 0o022 == 0
}

/// Root can replace any file anyway, so a root-owned file or directory is as trusted as one of this user's own, and a
/// process running as root (e.g. via sudo) trusts any owner.
#[cfg(target_family = "unix")]
fn owner_trusted(owner: u32, euid: u32) -> bool {
    owner == euid || owner == 0 || euid == 0
}

#[cfg(target_family = "windows")]
fn check_identity_dir(_: &Path, _: bool) -> Result<(), IdentityError> {
    Ok(())
}

/// Returns true when saving `path` would fail because the file or its parent directory is not writable (for example
/// mode `0400`, a `:ro` bind mount or read-only filesystem, `chattr +i`, or a non-writable parent directory on Unix).
fn is_identity_file_read_only(path: &Path) -> bool {
    let target = resolve_symlinks(path).unwrap_or_else(|_| path.to_path_buf());
    if target.metadata().is_ok_and(|m| m.permissions().readonly()) {
        return true;
    }
    match fs::OpenOptions::new().write(true).open(&target) {
        Ok(_) => {},
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            return true;
        },
        Err(_) => {},
    }
    is_dir_read_only(identity_dir(&target))
}

#[cfg(target_family = "unix")]
fn is_dir_read_only(dir: &Path) -> bool {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let Ok(c_dir) = CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    // W_OK | X_OK: saving writes `<name>.<pid>.tmp` in `dir` and renames it over the identity file.
    // SAFETY: `c_dir` is a valid NUL-terminated C string that outlives the `access` call.
    if unsafe { libc::access(c_dir.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
        return matches!(
            io::Error::last_os_error().kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
        );
    }
    false
}

#[cfg(target_family = "windows")]
fn is_dir_read_only(_dir: &Path) -> bool {
    // `write_identity_file` on Windows writes the file in place with `File::create` rather than creating and renaming
    // a sibling `.tmp` file, and Windows ignores the directory read-only attribute (which Explorer sets on customised
    // folders) when writing an existing file.
    false
}

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("Identity file has invalid permissions")]
    InvalidPermissions,
    #[error("Identity file was not found")]
    NotFound,
    #[error("Path is not a file")]
    NotFile,
    #[error(
        "Identity file has more than one hard link. The other name may be a `<name>.<timestamp>.bak` backup left by an \
         interrupted backup (delete it) or may be outside this directory; either way, run `cp {file} {file}.new && mv \
         {file}.new {file}` to give the file its own copy",
        file = .0.display()
    )]
    HardLinked(PathBuf),
    #[error("Identity file is owned by uid {owner}, not by the current user (uid {euid}) or root")]
    WrongOwner { owner: u32, euid: u32 },
    #[error("Malformed identity file at line {line}, column {column}")]
    Malformed { line: usize, column: usize },
    #[error("Public key does not match secret key")]
    PublicKeyMismatch,
    #[error("Node id does not match public key")]
    NodeIdMismatch,
    #[error(
        "Identity file '{}' is read-only or mounted as a single file and cannot be replaced; a change could not be \
         persisted",
        .0.display()
    )]
    ReadOnly(PathBuf),
    #[error("Could not persist identity file '{}': {source}", path.display())]
    PersistFailed { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl From<json5::Error> for IdentityError {
    fn from(err: json5::Error) -> Self {
        if let Some(pos) = err.position() {
            IdentityError::Malformed {
                line: pos.line.saturating_add(1),
                column: pos.column.saturating_add(1),
            }
        } else {
            IdentityError::Malformed { line: 0, column: 0 }
        }
    }
}

#[cfg(test)]
mod log_capture {
    use log::*;

    struct ThreadLocalLogger;

    thread_local! {
        /// (level, target, message) of every record logged on this thread, whatever its target.
        static CAPTURED_LOGS: std::cell::RefCell<Vec<(Level, String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    impl Log for ThreadLocalLogger {
        fn enabled(&self, _metadata: &Metadata) -> bool {
            true
        }

        fn log(&self, record: &Record) {
            CAPTURED_LOGS.with(|logs| {
                logs.borrow_mut()
                    .push((record.level(), record.target().to_string(), record.args().to_string()));
            });
        }

        fn flush(&self) {}
    }

    static LOGGER_INIT: std::sync::Once = std::sync::Once::new();
    static LOGGER: ThreadLocalLogger = ThreadLocalLogger;

    pub(super) fn with_captured_logs<F, R>(f: F) -> (R, Vec<(Level, String, String)>)
    where F: FnOnce() -> R {
        LOGGER_INIT.call_once(|| {
            let _unused = log::set_logger(&LOGGER);
            log::set_max_level(LevelFilter::Trace);
        });
        CAPTURED_LOGS.with(|logs| logs.borrow_mut().clear());
        let result = f();
        let captured = CAPTURED_LOGS.with(|logs| logs.borrow().clone());
        (result, captured)
    }
}

#[cfg(all(test, target_family = "unix"))]
mod test {
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};

    use tari_crypto::keys::SecretKey;

    use super::{log_capture::with_captured_logs, *};

    /// The identity directory must not be accessible by others, which tempfile does not ensure under every umask.
    fn owner_only_tempdir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    fn temp_path() -> (tempfile::TempDir, PathBuf) {
        let dir = owner_only_tempdir();
        let path = dir.path().join("identity.json");
        (dir, path)
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn it_creates_the_identity_file_with_the_required_permissions() {
        let (_dir, path) = temp_path();
        let _unused = fs::remove_file(&path);

        save_as_json(&path, &"identity").unwrap();

        assert_eq!(mode(&path), 0o600);
        read_identity_file(&path, true).unwrap();
    }

    #[test]
    fn it_tightens_the_permissions_of_an_existing_file_before_writing() {
        let (_dir, path) = temp_path();
        fs::write(&path, b"old contents").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        save_as_json(&path, &"identity").unwrap();

        assert_eq!(mode(&path), 0o600);
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.ends_with("\"identity\""), "unexpected contents: {contents}");
    }

    #[test]
    fn load_from_json_checks_permissions_and_handles_missing_file() {
        let (_dir, path) = temp_path();

        // Missing file returns Ok(None)
        let _unused = fs::remove_file(&path);
        assert!(load_from_json::<_, TorIdentity>(&path, true).unwrap().is_none());
        assert!(load_tor_identity(&path, true).unwrap().is_none());

        // File with loose permissions (0644) returns Err(IdentityError::InvalidPermissions)
        fs::write(&path, b"{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            load_from_json::<_, TorIdentity>(&path, true),
            Err(IdentityError::InvalidPermissions)
        ));
        // The Tor loader reports the same actionable error as the node identity
        let err = load_tor_identity(&path, true).unwrap_err();
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        let details = err.details.unwrap();
        assert!(
            details.contains(&format!(
                "restrict it instead with `chmod 600 {path}` or `chmod 400 {path}`",
                path = path.to_string_lossy()
            )),
            "expected path and chmod hint, got: {details}"
        );
        assert!(
            details.contains("Move the identity file aside and a new one, with a new onion address"),
            "permission error message must lead with moving the identity file aside: {details}"
        );
        // A process that never writes the identity cannot recreate it.
        let details = load_tor_identity(&path, false).unwrap_err().details.unwrap();
        assert!(
            details.contains("Move the identity file aside and start the base node so it creates a new one"),
            "got: {details}"
        );
        assert!(
            !details.to_lowercase().contains("delete"),
            "permission error message must not advise deleting the identity file: {details}"
        );

        // File with strict permissions (0600) succeeds to pass permission gate
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        // `{}` is not a valid TorIdentity, so loading must reach JSON parsing.
        assert!(matches!(
            load_from_json::<_, TorIdentity>(&path, true),
            Err(IdentityError::Malformed { .. })
        ));
    }

    #[test]
    fn truncated_identity_file_is_backed_up_and_regenerated_with_error_log() {
        let tmp = owner_only_tempdir();
        let dir = tmp.path();
        let path = dir.join("identity.json");

        let original_bytes = b"// truncated identity\n{\"node_id\":\"deadbeef\"";
        fs::write(&path, original_bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        let (res, logs) = with_captured_logs(|| {
            setup_node_identity(
                &path,
                Vec::new(),
                true,
                PeerFeatures::COMMUNICATION_NODE,
                TransportType::Tcp,
                true,
            )
        });
        let new_id = res.expect("setup_node_identity should back up and create a new identity");

        // Find the .bak file in `dir`
        let bak_files: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("bak"))
            .collect();
        assert_eq!(
            bak_files.len(),
            1,
            "expected exactly one .bak file, found: {bak_files:?}"
        );
        let bak_path = bak_files.first().unwrap();
        assert_eq!(fs::read(bak_path).unwrap(), original_bytes);

        // New identity file exists and loads cleanly into the newly generated identity
        let reloaded = load_node_identity(&path, TransportType::Tcp, true).unwrap();
        assert_eq!(reloaded.node_id(), new_id.node_id());
        assert_eq!(reloaded.public_key(), new_id.public_key());

        // Exactly one error log line naming the backup path, new node_id, and new public_key, and no warn log line
        let error_logs: Vec<&String> = logs
            .iter()
            .filter_map(|(lvl, target, msg)| (*lvl == Level::Error && target == LOG_TARGET).then_some(msg))
            .collect();
        let warn_logs: Vec<&String> = logs
            .iter()
            .filter_map(|(lvl, target, msg)| (*lvl == Level::Warn && target == LOG_TARGET).then_some(msg))
            .collect();
        assert!(warn_logs.is_empty(), "expected no warn logs, got: {warn_logs:?}");
        assert_eq!(error_logs.len(), 1, "expected one error log line, got: {error_logs:?}");
        let err_log = error_logs.first().unwrap();
        assert!(
            err_log.contains(&bak_path.display().to_string()),
            "error log must name backup path {}: {}",
            bak_path.display(),
            err_log
        );
        assert!(
            err_log.contains(&new_id.node_id().to_string()),
            "error log must name new node id: {err_log}"
        );
        assert!(
            err_log.contains(&new_id.public_key().to_string()),
            "error log must name new public key: {err_log}"
        );
    }

    /// The file `save_as_json` writes for `object`.
    fn saved_json<T: Serialize>(object: &T) -> String {
        let (_dir, path) = temp_path();
        save_as_json(&path, object).unwrap();
        fs::read_to_string(&path).unwrap()
    }

    /// `contents` cut off right after `secret` and its closing quote.
    fn truncated_after(contents: &str, secret: &str) -> String {
        let (prefix, _) = contents.split_once(&format!("{secret}\"")).unwrap();
        format!("{prefix}{secret}\"")
    }

    fn write_fixture(path: &Path, contents: &str) {
        fs::write(path, contents).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn assert_no_leak(secret: &str, err: Option<&ExitError>, logs: &[(Level, String, String)]) {
        // Any 16-character run of the secret counts, so a partly echoed secret is caught too.
        let leaks = |text: &str| {
            secret
                .as_bytes()
                .windows(16)
                .any(|w| text.contains(std::str::from_utf8(w).unwrap()))
        };
        if let Some(err) = err {
            let text = format!("{err} {err:?}");
            assert!(!leaks(&text), "exit error leaks the secret: {text}");
            assert!(
                text.contains("Malformed identity file at line") && text.contains(", column "),
                "expected line/column in exit error, got: {text}"
            );
        }
        for (level, target, msg) in logs {
            assert!(!leaks(msg), "{level} {target} log leaks the secret: {msg}");
        }
    }

    #[test]
    fn malformed_identity_file_does_not_leak_secret_key_through_setup() {
        let id = NodeIdentity::random(
            &mut rand::rng(),
            "/ip4/127.0.0.1/tcp/18141".parse().unwrap(),
            PeerFeatures::COMMUNICATION_NODE,
        );
        let secret = id.secret_key().to_hex();
        let saved = saved_json(&id);
        let (features, _) = saved.split_once("features: \"").unwrap().1.split_once('"').unwrap();
        // json5 echoes a rejected flag name back ("unrecognized named flag `<secret>`").
        let echoed = saved.replacen(features, &secret, 1);
        let json5_err = json5::from_str::<NodeIdentity>(&echoed).unwrap_err().to_string();
        assert!(
            json5_err.contains(&secret),
            "fixture must make json5 echo the secret: {json5_err}"
        );

        for contents in [truncated_after(&saved, &secret), echoed] {
            // (persist, create_id, read_only): backup and regenerate, declined prompt, non-persisting and read-only.
            for (persist, create_id, read_only) in [
                (true, true, false),
                (true, false, false),
                (false, true, false),
                (true, true, true),
            ] {
                let (_dir, path) = temp_path();
                write_fixture(&path, &contents);
                if read_only {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
                }
                let (res, logs) = with_captured_logs(|| {
                    setup_node_identity_with_prompts(
                        &path,
                        Vec::new(),
                        create_id,
                        PeerFeatures::COMMUNICATION_NODE,
                        TransportType::Tcp,
                        persist,
                        |_| false,
                        |_| false,
                    )
                });
                assert!(
                    logs.iter()
                        .any(|(_, _, msg)| msg.contains("Malformed identity file at line")),
                    "expected the load error in the logs, got: {logs:?}"
                );
                match res {
                    Ok(new_id) => {
                        assert!(persist && create_id && !read_only);
                        assert_ne!(new_id.public_key(), id.public_key());
                        assert_no_leak(&secret, None, &logs);
                    },
                    Err(err) => assert_no_leak(&secret, Some(&err), &logs),
                }
            }
        }
    }

    #[test]
    fn malformed_tor_identity_file_does_not_leak_private_key() {
        let key = "aGVsbG8gdGhpcyBpcyBhIHNlY3JldCB0b3IgZWQyNTUxOSBrZXkgYmxvYiBmb3IgdGVzdGluZw==";
        let tor_id = TorIdentity {
            private_key: tari_comms::tor::PrivateKey::Ed25519V3(key.to_string()),
            service_id: "pd6sf3mqkkkfrn4rk5odgcr2j5sn7m523a4tt7pzy5hrdvhafdgn7ydt".to_string(),
            onion_port: 18141,
        };
        // A key blob without its variant tag makes json5 echo the value back ("unknown variant `<key>`").
        let untagged = format!("// header\n{{\"private_key\":\"{key}\",\"service_id\":\"x\",\"onion_port\":1}}");
        let json5_err = json5::from_str::<TorIdentity>(&untagged).unwrap_err().to_string();
        assert!(
            json5_err.contains(key),
            "fixture must make json5 echo the key: {json5_err}"
        );

        for contents in [truncated_after(&saved_json(&tor_id), key), untagged] {
            let (_dir, path) = temp_path();
            write_fixture(&path, &contents);
            // A failed Tor load logs nothing itself; the marker proves the logs were captured at all.
            let (res, logs) = with_captured_logs(|| {
                info!(target: LOG_TARGET, "capture marker");
                load_tor_identity(&path, true)
            });
            assert!(!logs.is_empty(), "the test logger must be capturing");
            let err = res.unwrap_err();
            assert!(matches!(err.exit_code, ExitCode::ConfigError));
            assert_no_leak(key, Some(&err), &logs);
        }
    }

    #[test]
    fn directory_at_identity_path_returns_exit_error_and_creates_nothing() {
        let tmp = owner_only_tempdir();
        let dir = tmp.path();
        let identity_dir = dir.join("identity.json");
        fs::create_dir_all(&identity_dir).unwrap();

        let err = setup_node_identity(
            &identity_dir,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap_err();
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        assert!(
            identity_dir.is_dir(),
            "directory at identity path must not be moved or replaced"
        );

        let entries: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        assert_eq!(entries, vec![identity_dir]);
    }

    #[test]
    fn missing_identity_file_creates_new_without_backup() {
        let tmp = owner_only_tempdir();
        let dir = tmp.path();
        let path = dir.join("identity.json");

        let id = setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .expect("missing identity file should create a new one");
        assert!(path.is_file());
        let loaded = load_node_identity(&path, TransportType::Tcp, true).unwrap();
        assert_eq!(loaded.node_id(), id.node_id());

        let bak_files: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("bak"))
            .collect();
        assert!(
            bak_files.is_empty(),
            "no backup file should be created when original was missing"
        );
    }

    #[test]
    fn corrupt_identity_in_unwritable_parent_dir_is_treated_as_read_only_and_not_replaced() {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = owner_only_tempdir();
        let dir = tmp.path();
        let path = dir.join("identity.json");

        let original_bytes = b"// corrupt identity\n{broken";
        fs::write(&path, original_bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        // Make parent directory read+search only (0500) so `is_identity_file_read_only` stops before recovery/backup.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();

        let res = setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        );

        // Restore parent directory permissions before asserting so cleanup always succeeds.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();

        let err = res.expect_err("must stop as read-only when parent directory is unwritable");
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        let details = err.details.unwrap();
        assert!(
            details.contains("is read-only and could not be loaded") && details.contains("it will not be replaced"),
            "expected early read-only message, got: {details}"
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            original_bytes,
            "original corrupt file must remain untouched"
        );
        let entries: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        assert_eq!(entries, vec![path], "no backup or new identity file may be written");
    }

    #[test]
    fn failed_backup_aborts_without_overwriting_existing_identity() {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = owner_only_tempdir();
        let dir = tmp.path();
        let path = dir.join("identity.json");

        let original_bytes = b"// corrupt identity\n{broken";
        fs::write(&path, original_bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let before = mtime_and_inode(&path);

        // The directory is writable during `load_node_identity` and `is_identity_file_read_only`, so execution enters
        // `recover_or_create_node_identity`; making `dir` 0500 inside `prompt_corrupt` then forces
        // `backup_identity_file` to fail with `PermissionDenied`.
        let res = setup_node_identity_with_prompts(
            &path,
            Vec::new(),
            false,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
            |_| false,
            |_| {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
                true
            },
        );

        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();

        let err = res.expect_err("must fail when backup_identity_file fails");
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        let details = err.details.unwrap();
        assert!(
            details.contains("Could not back up existing node identity file"),
            "expected backup-failure message, got: {details}"
        );
        assert_eq!(fs::read(&path).unwrap(), original_bytes);
        assert_eq!(mtime_and_inode(&path), before);
        let entries: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        assert_eq!(entries, vec![path], "no backup or new identity file may be written");
    }

    #[test]
    fn multiple_backups_in_same_second_do_not_overwrite_each_other() {
        let tmp = owner_only_tempdir();
        let dir = tmp.path();
        let path = dir.join("identity.json");

        let first_corrupt = b"// first corrupt identity\n{first";
        fs::write(&path, first_corrupt).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .expect("first backup and recreate should succeed");

        let second_corrupt = b"// second corrupt identity\n{second";
        fs::write(&path, second_corrupt).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .expect("second backup and recreate should succeed");

        let mut bak_contents: Vec<Vec<u8>> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("bak"))
            .map(|p| fs::read(p).unwrap())
            .collect();
        bak_contents.sort();

        let mut expected = vec![first_corrupt.to_vec(), second_corrupt.to_vec()];
        expected.sort();
        assert_eq!(
            bak_contents, expected,
            "both corrupt identity files must be preserved in distinct .bak files"
        );
    }

    #[test]
    fn missing_identity_with_eof_on_stdin_creates_identity_while_corrupt_aborts() {
        let tmp = owner_only_tempdir();
        let dir = tmp.path();
        let path = dir.join("identity.json");

        // Missing file + create_id == false + EOF on stdin (simulated via prompt_default_yes_on_eof -> true)
        // creates the identity on first start without a terminal.
        let created = setup_node_identity_with_prompts(
            &path,
            Vec::new(),
            false,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
            |_| true,
            |_| false,
        )
        .expect("missing identity with EOF-means-yes must create identity on first start");
        assert!(path.is_file());
        assert_eq!(
            load_node_identity(&path, TransportType::Tcp, true).unwrap().node_id(),
            created.node_id()
        );

        // Corrupt file + create_id == false + EOF on stdin (simulated via prompt -> false)
        // refuses to replace the corrupt identity.
        let corrupt_bytes = b"// corrupt identity\n{broken";
        fs::write(&path, corrupt_bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        let err = setup_node_identity_with_prompts(
            &path,
            Vec::new(),
            false,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
            |_| true,
            |_| false,
        )
        .expect_err("corrupt identity with EOF-means-no must abort");
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        assert_eq!(fs::read(&path).unwrap(), corrupt_bytes);
    }

    fn fresh_identity_file(signed: bool) -> (tempfile::TempDir, PathBuf, NodeIdentity) {
        let tmp = owner_only_tempdir();
        let dir = tmp.path();
        let path = dir.join("identity.json");
        let id = NodeIdentity::with_signature_unchecked(
            tari_comms::types::CommsSecretKey::random(&mut rand::rng()),
            vec!["/ip4/127.0.0.1/tcp/18141".parse().unwrap()],
            PeerFeatures::COMMUNICATION_NODE,
            None,
        );
        if signed {
            id.sign();
        }
        save_as_json(&path, &id).unwrap();
        (tmp, path, id)
    }

    fn mtime_and_inode(path: &Path) -> (SystemTime, u64) {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path).unwrap();
        (meta.modified().unwrap(), meta.ino())
    }

    fn tmp_path(path: &Path) -> PathBuf {
        identity_temp_path(path, std::process::id())
    }

    #[test]
    fn loading_an_unchanged_signed_identity_does_not_write() {
        let (_dir, path, _id) = fresh_identity_file(true);
        let before = mtime_and_inode(&path);

        load_node_identity(&path, TransportType::Tcp, true).unwrap();

        assert_eq!(mtime_and_inode(&path), before);
    }

    #[test]
    fn loading_an_unsigned_identity_writes_via_temp_file_and_rename() {
        let (_dir, path, id) = fresh_identity_file(false);
        let (_, inode_before) = mtime_and_inode(&path);

        let loaded = load_node_identity(&path, TransportType::Tcp, true).unwrap();

        assert!(loaded.is_signed());
        assert_eq!(loaded.public_key(), id.public_key());
        assert_ne!(
            mtime_and_inode(&path).1,
            inode_before,
            "file must be replaced by rename"
        );
        assert!(!tmp_path(&path).exists(), "no temp file may remain");
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn crash_before_rename_leaves_original_and_stale_temp_is_replaced() {
        let (_dir, path, _id) = fresh_identity_file(false);
        let original = fs::read(&path).unwrap();

        // Simulates dying after the temp file is written and synced, before the rename.
        let stale_tmp = write_identity_temp_file(&path, b"", b"partial").unwrap();
        assert_eq!(stale_tmp, identity_temp_path(&path, std::process::id()));
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(stale_tmp.exists());
        assert_eq!(mode(&stale_tmp), 0o600);

        // The next write must not be blocked by the stale temp file.
        load_node_identity(&path, TransportType::Tcp, true).unwrap();
        assert!(!stale_tmp.exists());
        assert_ne!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn read_only_identity_needing_a_signature_is_not_modified() {
        let (_dir, path, _id) = fresh_identity_file(false);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let original = fs::read(&path).unwrap();
        let before = mtime_and_inode(&path);

        let err = load_node_identity(&path, TransportType::Tcp, true).unwrap_err();

        assert!(matches!(&err, IdentityError::ReadOnly(p) if p == &path), "got {err:?}");
        assert!(err.to_string().contains(&path.display().to_string()));
        assert!(matches!(save_as_json(&path, &"changed"), Err(IdentityError::ReadOnly(p)) if p == path));
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(mtime_and_inode(&path), before);
        assert!(!tmp_path(&path).exists());
    }

    #[test]
    fn non_persisting_setup_never_writes_the_identity_file() {
        let (_dir, path, id) = fresh_identity_file(false);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let original = fs::read(&path).unwrap();
        let before = mtime_and_inode(&path);

        let loaded = setup_node_identity(
            &path,
            vec!["/ip4/127.0.0.2/tcp/18141".parse().unwrap()],
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            false,
        )
        .unwrap();

        assert_eq!(loaded.public_key(), id.public_key());
        assert!(loaded.is_signed());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(mtime_and_inode(&path), before);

        // A missing identity is an error rather than being created.
        let dir = path.parent().unwrap().to_path_buf();
        let missing = dir.join("missing.json");
        let err = setup_node_identity(
            &missing,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            false,
        )
        .unwrap_err();
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        assert!(!missing.exists());
    }

    #[test]
    fn failed_save_during_load_is_fatal_and_never_replaces_the_identity() {
        let (dir, path, _id) = fresh_identity_file(false);
        let original = fs::read(&path).unwrap();
        // A directory at the temp path makes the save fail with an error other than a read-only target.
        fs::create_dir_all(tmp_path(&path)).unwrap();

        let err = load_node_identity(&path, TransportType::Tcp, true).unwrap_err();
        assert!(matches!(err, IdentityError::PersistFailed { .. }), "got {err:?}");

        let err = setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap_err();
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        assert_eq!(fs::read(&path).unwrap(), original);
        let bak_files: Vec<PathBuf> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("bak"))
            .collect();
        assert!(
            bak_files.is_empty(),
            "a good identity must not be backed up: {bak_files:?}"
        );
    }

    #[test]
    fn only_read_only_mount_write_errors_are_read_only() {
        for kind in [io::ErrorKind::ReadOnlyFilesystem, io::ErrorKind::ResourceBusy] {
            assert!(is_read_only_mount_error(&kind.into()));
        }
        assert!(!is_read_only_mount_error(&io::ErrorKind::PermissionDenied.into()));
    }

    fn addr(s: &str) -> Multiaddr {
        s.parse().unwrap()
    }

    const ONION_A: &str = "/onion3/pd6sf3mqkkkfrn4rk5odgcr2j5sn7m523a4tt7pzy5hrdvhafdgn7ydt:18141";
    const ONION_B: &str = "/onion3/vww6ybal4bd7szmgncyruucpgfkqahzddi37ktceo3ah7ngmcopnpyyd:18141";
    const TCP: &str = "/ip4/127.0.0.1/tcp/18189";

    #[test]
    fn with_onion_address_replaces_old_onion_and_keeps_other_addresses() {
        assert_eq!(with_onion_address(vec![addr(ONION_A), addr(TCP)], addr(ONION_B)), vec![
            addr(TCP),
            addr(ONION_B)
        ]);
        assert_eq!(with_onion_address(vec![addr(ONION_B)], addr(ONION_B)), vec![addr(
            ONION_B
        )]);
    }

    #[test]
    fn hidden_service_transport_keeps_the_stored_onion_and_drops_configured_ones() {
        let (_dir, path) = temp_path();
        let tcp_b = addr("/ip4/127.0.0.1/tcp/18142");
        // SOCKS5 keeps the configured onion, so it ends up stored.
        setup_node_identity(
            &path,
            vec![addr(TCP), addr(ONION_A)],
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Socks5,
            true,
        )
        .unwrap();
        for persist in [true, false] {
            let loaded = setup_node_identity(
                &path,
                vec![tcp_b.clone(), addr(ONION_B)],
                false,
                PeerFeatures::COMMUNICATION_NODE,
                TransportType::Tor,
                persist,
            )
            .unwrap();
            assert_eq!(
                loaded.public_addresses(),
                vec![tcp_b.clone(), addr(ONION_A)],
                "persist: {persist}"
            );
        }
    }

    #[test]
    fn filter_addresses_for_transport_drops_configured_onions_unless_socks() {
        let configured = vec![addr(TCP), addr(ONION_A)];
        for transport in [TransportType::Tcp, TransportType::Tor, TransportType::TcpTor] {
            assert_eq!(filter_addresses_for_transport(configured.clone(), transport), vec![
                addr(TCP)
            ]);
        }
        assert_eq!(
            filter_addresses_for_transport(configured.clone(), TransportType::Socks5),
            configured
        );
    }

    #[test]
    fn unwritable_directory_is_not_reported_as_read_only_file() {
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        if unsafe { geteuid() } == 0 {
            return;
        }
        let (dir, path, _id) = fresh_identity_file(false);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();

        let res = load_node_identity(&path, TransportType::Tcp, true);

        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let err = res.unwrap_err();
        assert!(matches!(err, IdentityError::PersistFailed { .. }), "got {err:?}");
    }

    #[test]
    fn read_only_signed_identity_with_different_formatting_loads_without_writing() {
        let tmp = owner_only_tempdir();
        let path = tmp.path().join("identity.json");
        let id = NodeIdentity::random(
            &mut rand::rng(),
            "/ip4/127.0.0.1/tcp/18141".parse().unwrap(),
            PeerFeatures::COMMUNICATION_NODE,
        );
        let contents = format!(
            "// This file is generated by the Tari base node.\n\n{}\n",
            *serialize_to_json(&id).unwrap()
        );
        fs::write(&path, contents.as_bytes()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let before = mtime_and_inode(&path);

        let loaded = load_node_identity(&path, TransportType::Tcp, true).unwrap();

        assert_eq!(loaded.public_key(), id.public_key());
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);
        assert_eq!(mtime_and_inode(&path), before);
    }

    #[test]
    fn symlinked_identity_is_loaded_and_saved_through_the_link() {
        let (dir, real, id) = fresh_identity_file(false);
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        // The identity is unsigned, so this load writes the signature back through the link.
        let loaded = load_node_identity(&link, TransportType::Tcp, true).unwrap();
        assert_eq!(loaded.public_key(), id.public_key());
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        let before = mtime_and_inode(&real);
        load_node_identity(&link, TransportType::Tcp, true).unwrap();
        assert_eq!(
            mtime_and_inode(&real),
            before,
            "the signature must already be saved at the target"
        );

        save_as_json(&link, &"other").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(
            load_from_json::<_, String>(&real, false).unwrap().as_deref(),
            Some("other")
        );
        assert_eq!(mode(&real), 0o600);
    }

    #[test]
    fn dangling_symlink_creates_the_identity_at_its_target() {
        let tmp = owner_only_tempdir();
        fs::create_dir_all(tmp.path().join("secrets")).unwrap();
        let link = tmp.path().join("identity.json");
        let real = tmp.path().join("secrets").join("identity.json");
        std::os::unix::fs::symlink("secrets/identity.json", &link).unwrap();

        let created = setup_node_identity(
            &link,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap();

        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(mode(&real), 0o600);
        let loaded = load_node_identity(&link, TransportType::Tcp, false).unwrap();
        assert_eq!(loaded.public_key(), created.public_key());
    }

    #[test]
    fn symlink_cycle_is_an_error_and_nothing_is_created() {
        let tmp = owner_only_tempdir();
        let link = tmp.path().join("identity.json");
        std::os::unix::fs::symlink("identity.json", &link).unwrap();

        assert!(matches!(
            load_from_json::<_, String>(&link, true),
            Err(IdentityError::Io(_))
        ));
        assert!(save_as_json(&link, &"identity").is_err());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn hard_linked_identity_is_rejected_on_load_and_save() {
        let (dir, path, _id) = fresh_identity_file(true);
        let original = fs::read(&path).unwrap();
        fs::hard_link(&path, dir.path().join("other.json")).unwrap();

        let err = load_node_identity(&path, TransportType::Tcp, true).unwrap_err();
        assert!(matches!(err, IdentityError::HardLinked(_)), "got {err:?}");
        let fix = format!("cp {p} {p}.new && mv {p}.new {p}", p = path.display());
        assert!(err.to_string().contains(&fix), "got {err}");
        let err = save_as_json(&path, &"other").unwrap_err();
        assert!(matches!(err, IdentityError::HardLinked(_)), "got {err:?}");
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn root_uses_and_rewrites_an_identity_owned_by_another_user() {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } != 0 {
            // Only root can give a file to another user.
            return;
        }
        let (_dir, path, id) = fresh_identity_file(false);
        std::os::unix::fs::chown(&path, Some(1), Some(1)).unwrap();

        let loaded = load_node_identity(&path, TransportType::Tcp, true).unwrap();

        assert_eq!(loaded.public_key(), id.public_key());
        let metadata = fs::metadata(&path).unwrap();
        assert_eq!(
            (metadata.uid(), metadata.gid()),
            (1, 1),
            "the rewrite must keep the owner"
        );
    }

    #[test]
    fn only_owner_only_modes_are_accepted() {
        let (_dir, path, _id) = fresh_identity_file(true);
        for accepted in [0o400, 0o600] {
            fs::set_permissions(&path, fs::Permissions::from_mode(accepted)).unwrap();
            load_node_identity(&path, TransportType::Tcp, false)
                .unwrap_or_else(|e| panic!("mode {accepted:o} must be accepted: {e:?}"));
        }
        for rejected in [0o640, 0o644] {
            fs::set_permissions(&path, fs::Permissions::from_mode(rejected)).unwrap();
            let err = load_node_identity(&path, TransportType::Tcp, false).unwrap_err();
            assert!(
                matches!(err, IdentityError::InvalidPermissions),
                "mode {rejected:o}: got {err:?}"
            );
        }
    }

    #[test]
    fn unreadable_identity_is_refused_not_replaced() {
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            // Root can read the file whatever its mode.
            return;
        }
        let (dir, path, _id) = fresh_identity_file(true);
        let original = fs::read(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o200)).unwrap();

        let err = setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap_err();

        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        assert!(err.details.unwrap().contains("chmod 600"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), original);
        let entries: Vec<PathBuf> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        assert_eq!(entries, vec![path], "no backup may be created");
    }

    #[test]
    fn non_utf8_identity_is_backed_up_and_regenerated() {
        let tmp = owner_only_tempdir();
        let path = tmp.path().join("identity.json");
        let garbage = b"\xff\xfe{not utf-8";
        fs::write(&path, garbage).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        let err = load_node_identity(&path, TransportType::Tcp, true).unwrap_err();
        assert!(matches!(err, IdentityError::Malformed { .. }), "got {err:?}");
        setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap();

        load_node_identity(&path, TransportType::Tcp, false).unwrap();
        let backups: Vec<Vec<u8>> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("bak"))
            .map(|p| fs::read(p).unwrap())
            .collect();
        assert_eq!(backups, vec![garbage.to_vec()]);
    }

    #[test]
    fn unreadable_identity_io_error_is_fatal_not_replaced() {
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            // Root ignores the missing search permission.
            return;
        }
        let (dir, path, _id) = fresh_identity_file(true);
        let original = fs::read(&path).unwrap();
        // Without search permission even the metadata lookup fails, leaving an unclassified I/O error.
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o600)).unwrap();

        let load_err = load_node_identity(&path, TransportType::Tcp, true).unwrap_err();
        let err = setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap_err();

        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(load_err, IdentityError::Io(_)), "got {load_err:?}");
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        assert!(err.details.unwrap().contains("could not be read"));
        assert_eq!(fs::read(&path).unwrap(), original);
        let entries: Vec<PathBuf> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        assert_eq!(entries, vec![path], "no backup may be created");
    }

    #[test]
    fn unix_socket_at_identity_path_is_refused_not_replaced() {
        let tmp = owner_only_tempdir();
        let path = tmp.path().join("identity.json");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();

        let err = load_node_identity(&path, TransportType::Tcp, true).unwrap_err();
        assert!(matches!(err, IdentityError::NotFile), "got {err:?}");
        let err = setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap_err();
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        let entries: Vec<PathBuf> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        assert_eq!(entries, vec![path], "no backup may be created");
    }

    #[test]
    fn first_start_on_an_empty_base_path_creates_the_identity() {
        let tmp = owner_only_tempdir();
        let config_dir = tmp.path().join("base").join("mainnet").join("config");
        // The startup order of the node: the log config directory, then the config file, then the identity.
        create_private_dir_all(config_dir.join("base_node")).unwrap();
        tari_common::configuration::utils::write_config_to(config_dir.join("config.toml"), &["x"]).unwrap();
        setup_node_identity(
            config_dir.join("base_node_id.json"),
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap();

        assert_eq!(mode(&config_dir), 0o700);
    }

    #[test]
    fn missing_tor_identity_checks_an_existing_directory() {
        let tmp = owner_only_tempdir();
        let path = tmp.path().join("tor_id.json");
        assert!(load_tor_identity(&path, true).unwrap().is_none());
        // A missing directory is created private by the save.
        assert!(
            load_tor_identity(tmp.path().join("missing").join("tor_id.json"), true)
                .unwrap()
                .is_none()
        );

        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(load_tor_identity(&path, true).unwrap().is_none());
        assert_eq!(mode(tmp.path()), 0o700);
    }

    #[test]
    fn missing_identity_directory_is_created_owner_only() {
        let tmp = owner_only_tempdir();
        let path = tmp.path().join("a").join("b").join("identity.json");

        save_as_json(&path, &"identity").unwrap();

        assert_eq!(mode(&tmp.path().join("a")), 0o700);
        assert_eq!(mode(&tmp.path().join("a").join("b")), 0o700);
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn existing_identity_directory_accessible_by_others_is_tightened() {
        let (dir, path, id) = fresh_identity_file(true);
        let readable = format!("Made identity directory '{}' owner-only (0700)", dir.path().display());
        let writable = format!("Identity directory '{}' was writable", dir.path().display());
        for (loose, expect_writable) in [(0o755, false), (0o777, true)] {
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(loose)).unwrap();
            let (loaded, logs) = with_captured_logs(|| load_node_identity(&path, TransportType::Tcp, true));
            assert_eq!(loaded.unwrap().public_key(), id.public_key());
            assert_eq!(mode(dir.path()), 0o700);
            let warned = |prefix: &str| {
                logs.iter()
                    .any(|(level, _, msg)| *level == Level::Warn && msg.starts_with(prefix))
            };
            assert_eq!(warned(&writable), expect_writable, "{logs:?}");
            assert_eq!(warned(&readable), !expect_writable, "{logs:?}");

            fs::set_permissions(dir.path(), fs::Permissions::from_mode(loose)).unwrap();
            save_as_json(dir.path().join("new.json"), &"identity").unwrap();
            assert_eq!(mode(dir.path()), 0o700);
        }
    }

    #[test]
    fn non_persisting_load_never_changes_the_directory() {
        let (dir, path, id) = fresh_identity_file(true);
        let tor_path = dir.path().join("tor_id.json");

        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let loaded = load_node_identity(&path, TransportType::Tcp, false).unwrap();
        assert_eq!(loaded.public_key(), id.public_key());
        assert!(load_tor_identity(&tor_path, false).unwrap().is_none());
        assert_eq!(mode(dir.path()), 0o755);

        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o777)).unwrap();
        let (loaded, logs) = with_captured_logs(|| load_node_identity(&path, TransportType::Tcp, false));
        let tor = load_tor_identity(&tor_path, false);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(loaded.unwrap().public_key(), id.public_key());
        assert!(tor.unwrap().is_none());
        assert!(
            logs.iter()
                .any(|(level, _, msg)| *level == Level::Warn && msg.contains("can be written by another user")),
            "{logs:?}"
        );
    }

    #[test]
    fn tightening_keeps_special_bits() {
        let (dir, path, _id) = fresh_identity_file(true);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o1755)).unwrap();

        load_node_identity(&path, TransportType::Tcp, true).unwrap();

        assert_eq!(mode(dir.path()), 0o1700);
    }

    #[test]
    fn fix_hint_names_the_directory_the_kernel_resolves() {
        let tmp = owner_only_tempdir();
        let real = tmp.path().join("a");
        fs::create_dir_all(real.join("b")).unwrap();
        std::os::unix::fs::symlink(real.join("b"), tmp.path().join("link")).unwrap();

        // `link/..` is `a` to the kernel but `tmp` to a lexical clean-up.
        let hint = dir_fix_hint(&tmp.path().join("link").join(".."), 1000);

        assert!(
            hint.contains(&format!("'{}'", fs::canonicalize(&real).unwrap().display())),
            "{hint}"
        );
    }

    #[test]
    fn listable_directory_warning_is_logged_once() {
        let (dir, path, _id) = fresh_identity_file(true);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();

        let ((), logs) = with_captured_logs(|| {
            load_node_identity(&path, TransportType::Tcp, false).unwrap();
            load_node_identity(&path, TransportType::Tcp, false).unwrap();
        });

        let warnings = logs
            .iter()
            .filter(|(level, _, msg)| *level == Level::Warn && msg.contains("can be listed by group or others"))
            .count();
        assert_eq!(warnings, 1, "{logs:?}");
        assert!(
            logs.iter()
                .any(|(_, _, msg)| msg.contains("to silence this, as the node user"))
        );
    }

    #[test]
    fn identity_directory_acceptance() {
        let euid = 1000;
        for (owner, mode, acceptable) in [
            (euid, 0o700, true),
            // Left like this when tightening failed: listable but not writable by others
            (euid, 0o755, true),
            (euid, 0o775, false),
            (euid, 0o777, false),
            (0, 0o755, true),
            (0, 0o777, false),
            (0, 0o1777, false),
            (1001, 0o700, false),
        ] {
            assert_eq!(
                dir_acceptable(owner, mode, euid),
                acceptable,
                "owner {owner}, mode {mode:o}"
            );
        }

        // Running as root trusts a directory of any owner, but not one that others can write.
        assert!(dir_acceptable(1001, 0o700, 0));
        assert!(!dir_acceptable(1001, 0o777, 0));

        assert_eq!(
            insecure_dir_warning(Path::new("/data/config"), 0, 0o777, euid),
            "Identity directory '/data/config' (owner uid 0, mode 0777) can be written by another user, who could \
             replace the identity files in it: check that they are yours (or delete them so new ones are created), \
             then as the node user, `mkdir -m 700 <new dir>`, move the identity files there and point `identity_file` \
             / `tor_identity_file` at it, or if '/data/config' is dedicated to this node, run `chown 1000 \
             '/data/config' && chmod 700 '/data/config'` as root"
        );
        assert!(!dir_fix_hint(Path::new("/data/config"), euid).contains("planted"));
        assert!(dir_fix_hint(Path::new("config"), euid).contains(&format!(
            "'{}'",
            std::env::current_dir().unwrap().join("config").display()
        )));
    }

    #[test]
    fn root_uses_an_identity_directory_owned_by_another_user() {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } != 0 {
            // Only root can give a directory to another user.
            return;
        }
        let (dir, path, id) = fresh_identity_file(true);
        std::os::unix::fs::chown(dir.path(), Some(1), None).unwrap();

        let loaded = load_node_identity(&path, TransportType::Tcp, true).unwrap();

        assert_eq!(loaded.public_key(), id.public_key());
        assert_eq!(fs::metadata(dir.path()).unwrap().uid(), 1);
    }

    #[test]
    fn concurrent_saves_in_one_process_do_not_collide() {
        let (_dir, path) = temp_path();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..10 {
                        let id = NodeIdentity::random(
                            &mut rand::rng(),
                            "/ip4/127.0.0.1/tcp/18141".parse().unwrap(),
                            PeerFeatures::COMMUNICATION_NODE,
                        );
                        save_as_json(&path, &id).unwrap();
                    }
                });
            }
        });
        load_node_identity(&path, TransportType::Tcp, false).unwrap();
        assert!(!tmp_path(&path).exists());
    }

    #[test]
    fn loading_identity_with_onion_addresses_under_tcp_leaves_file_unchanged() {
        let tcp: Multiaddr = "/ip4/127.0.0.1/tcp/18141".parse().unwrap();
        let onion: Multiaddr = "/onion3/pd6sf3mqkkkfrn4rk5odgcr2j5sn7m523a4tt7pzy5hrdvhafdgn7ydt:18141"
            .parse()
            .unwrap();
        let (_dir, path) = temp_path();
        let id = NodeIdentity::random_multiple_addresses(
            &mut rand::rng(),
            vec![tcp.clone(), onion.clone()],
            PeerFeatures::COMMUNICATION_NODE,
        );
        save_as_json(&path, &id).unwrap();
        let original = fs::read(&path).unwrap();
        let before = mtime_and_inode(&path);

        let loaded_tcp = load_node_identity(&path, TransportType::Tcp, true).unwrap();
        assert_eq!(loaded_tcp.public_addresses(), vec![tcp.clone()]);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(mtime_and_inode(&path), before);

        // A read-only (0400) signed identity with an onion address also loads under TCP without writing.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let loaded_ro = load_node_identity(&path, TransportType::Tcp, true).unwrap();
        assert_eq!(loaded_ro.public_addresses(), vec![tcp.clone()]);
        assert_eq!(mtime_and_inode(&path), before);

        // A writable (0600) unsigned identity repairs its signature without stripping onion addresses.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let unsigned = NodeIdentity::with_signature_unchecked(
            tari_comms::types::CommsSecretKey::random(&mut rand::rng()),
            vec![tcp.clone(), onion.clone()],
            PeerFeatures::COMMUNICATION_NODE,
            None,
        );
        save_as_json(&path, &unsigned).unwrap();
        let repaired_tcp = load_node_identity(&path, TransportType::Tcp, true).unwrap();
        assert_eq!(repaired_tcp.public_addresses(), vec![tcp.clone()]);
        let reloaded = load_node_identity(&path, TransportType::Tor, false).unwrap();
        assert_eq!(reloaded.public_addresses(), vec![tcp, onion]);
        reloaded
            .identity_signature_read()
            .as_ref()
            .unwrap()
            .verify(reloaded.public_key(), reloaded.features(), &reloaded.public_addresses())
            .unwrap();

        // An unsigned 0400 identity loaded under TCP still fails with ReadOnly.
        save_as_json(&path, &unsigned).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let before_unsigned = mtime_and_inode(&path);
        let err = load_node_identity(&path, TransportType::Tcp, true).unwrap_err();
        assert!(matches!(err, IdentityError::ReadOnly(_)), "got {err:?}");
        assert_eq!(mtime_and_inode(&path), before_unsigned);
    }

    #[test]
    fn setup_node_identity_replaces_persisted_addresses_with_configured_set() {
        let (_dir, path) = temp_path();
        let addr_a: Multiaddr = "/ip4/127.0.0.1/tcp/18141".parse().unwrap();
        let addr_b: Multiaddr = "/ip4/127.0.0.1/tcp/18142".parse().unwrap();
        let onion: Multiaddr = "/onion3/pd6sf3mqkkkfrn4rk5odgcr2j5sn7m523a4tt7pzy5hrdvhafdgn7ydt:18141"
            .parse()
            .unwrap();
        let created = setup_node_identity(
            &path,
            vec![addr_a.clone(), onion.clone()],
            true,
            PeerFeatures::COMMUNICATION_NODE,
            // SOCKS5 keeps a configured onion; hidden-service transports drop it for the hosted one.
            TransportType::Socks5,
            true,
        )
        .unwrap();

        // Non-TCP transports preserve persisted Onion3 addresses and warn on dropped ones.
        let (res, logs) = with_captured_logs(|| {
            setup_node_identity(
                &path,
                vec![addr_b.clone()],
                false,
                PeerFeatures::COMMUNICATION_NODE,
                TransportType::Socks5,
                true,
            )
        });
        let reloaded = res.unwrap();
        assert_eq!(reloaded.node_id(), created.node_id());
        assert_eq!(reloaded.public_addresses(), vec![addr_b.clone(), onion.clone()]);
        let warn_logs: Vec<&String> = logs
            .iter()
            .filter_map(|(lvl, _, msg)| (*lvl == Level::Warn).then_some(msg))
            .collect();
        assert_eq!(warn_logs.len(), 1, "expected one warn log, got: {warn_logs:?}");
        let warn_log = warn_logs.first().unwrap();
        assert!(warn_log.contains(&addr_a.to_string()), "got: {warn_log}");
        assert!(warn_log.contains("p2p.public_addresses"), "got: {warn_log}");
        save_as_json(&path, &*reloaded).unwrap();
        let expected_sig = reloaded.identity_signature_read().clone();

        // A read-only (0400) signed identity holding [tcp, onion] with configured [tcp] (including duplicates)
        // loads under TcpTor and TorTcp with the address list and signature unchanged.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let before_ro = mtime_and_inode(&path);
        for transport in [TransportType::TcpTor, TransportType::TorTcp] {
            let loaded = setup_node_identity(
                &path,
                vec![addr_b.clone(), addr_b.clone()],
                false,
                PeerFeatures::COMMUNICATION_NODE,
                transport,
                true,
            )
            .unwrap();
            assert_eq!(loaded.public_addresses(), vec![addr_b.clone(), onion.clone()]);
            assert_eq!(*loaded.identity_signature_read(), expected_sig);
            assert_eq!(mtime_and_inode(&path), before_ro);
        }

        // Under TCP, only the configured TCP addresses remain in memory.
        let reloaded_tcp = setup_node_identity(
            &path,
            vec![addr_b.clone()],
            false,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap();
        assert_eq!(reloaded_tcp.node_id(), created.node_id());
        assert_eq!(reloaded_tcp.public_addresses(), vec![addr_b]);
    }

    #[test]
    fn read_only_identity_keeps_unconfigured_persisted_addresses() {
        let (_dir, path) = temp_path();
        let tcp: Multiaddr = "/ip4/127.0.0.1/tcp/18141".parse().unwrap();
        let onion: Multiaddr = "/onion3/pd6sf3mqkkkfrn4rk5odgcr2j5sn7m523a4tt7pzy5hrdvhafdgn7ydt:18141"
            .parse()
            .unwrap();
        let id = NodeIdentity::random_multiple_addresses(
            &mut rand::rng(),
            vec![tcp.clone(), onion.clone()],
            PeerFeatures::COMMUNICATION_NODE,
        );
        save_as_json(&path, &id).unwrap();
        let expected_sig = id.identity_signature_read().clone();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let before = mtime_and_inode(&path);

        // When persist is true and the file is 0400, unconfigured persisted addresses are kept with a warning.
        let (res, logs) = with_captured_logs(|| {
            setup_node_identity(
                &path,
                Vec::new(),
                false,
                PeerFeatures::COMMUNICATION_NODE,
                TransportType::TcpTor,
                true,
            )
        });
        let loaded = res.unwrap();
        assert_eq!(loaded.public_addresses(), vec![tcp.clone(), onion.clone()]);
        assert_eq!(*loaded.identity_signature_read(), expected_sig);
        save_as_json(&path, &*loaded).unwrap();
        assert_eq!(mtime_and_inode(&path), before);

        let warn_logs: Vec<&String> = logs
            .iter()
            .filter_map(|(lvl, _, msg)| (*lvl == Level::Warn).then_some(msg))
            .collect();
        assert_eq!(warn_logs.len(), 1, "expected one warn log, got: {warn_logs:?}");
        let warn_log = warn_logs.first().unwrap();
        assert!(warn_log.contains(&tcp.to_string()), "got: {warn_log}");
        assert!(warn_log.contains("writable"), "got: {warn_log}");
        assert!(warn_log.contains("p2p.public_addresses"), "got: {warn_log}");

        // Under TCP, bootstrap does not persist the identity, so even a 0400 file replaces addresses in memory.
        let loaded_tcp = setup_node_identity(
            &path,
            Vec::new(),
            false,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap();
        assert!(loaded_tcp.public_addresses().is_empty());
        assert_eq!(mtime_and_inode(&path), before);

        // Making the file writable once allows the authoritative replace to drop the unconfigured address.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let writable = setup_node_identity(
            &path,
            Vec::new(),
            false,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::TcpTor,
            true,
        )
        .unwrap();
        assert_eq!(writable.public_addresses(), vec![onion]);
    }

    #[test]
    fn identity_in_unwritable_directory_keeps_unconfigured_persisted_addresses() {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let (dir, path) = temp_path();
        let tcp: Multiaddr = "/ip4/127.0.0.1/tcp/18141".parse().unwrap();
        let onion: Multiaddr = "/onion3/pd6sf3mqkkkfrn4rk5odgcr2j5sn7m523a4tt7pzy5hrdvhafdgn7ydt:18141"
            .parse()
            .unwrap();
        let id = NodeIdentity::random_multiple_addresses(
            &mut rand::rng(),
            vec![tcp.clone(), onion.clone()],
            PeerFeatures::COMMUNICATION_NODE,
        );
        save_as_json(&path, &id).unwrap();
        assert_eq!(mode(&path), 0o600);
        let expected_sig = id.identity_signature_read().clone();
        let before = mtime_and_inode(&path);

        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let (load_res, logs) = with_captured_logs(|| {
            setup_node_identity(
                &path,
                Vec::new(),
                false,
                PeerFeatures::COMMUNICATION_NODE,
                TransportType::TcpTor,
                true,
            )
        });
        let save_res = load_res.as_ref().ok().map(|loaded| save_as_json(&path, &**loaded));
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();

        let loaded = load_res.unwrap();
        save_res.unwrap().unwrap();
        assert_eq!(loaded.public_addresses(), vec![tcp.clone(), onion]);
        assert_eq!(*loaded.identity_signature_read(), expected_sig);
        assert_eq!(mtime_and_inode(&path), before);
        assert!(
            logs.iter()
                .any(|(lvl, _, msg)| *lvl == Level::Warn && msg.contains(&tcp.to_string())),
            "expected warning naming unconfigured address, got {logs:?}"
        );
    }

    #[test]
    fn read_only_corrupt_identity_is_not_replaced() {
        for corrupt in [b"// corrupt identity\n{broken".as_slice(), b"\xff\xfe{".as_slice()] {
            let tmp = owner_only_tempdir();
            let path = tmp.path().join("identity.json");
            fs::write(&path, corrupt).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
            let before = mtime_and_inode(&path);

            let err = setup_node_identity(
                &path,
                Vec::new(),
                true,
                PeerFeatures::COMMUNICATION_NODE,
                TransportType::Tcp,
                true,
            )
            .unwrap_err();

            assert!(matches!(err.exit_code, ExitCode::ConfigError));
            assert!(err.details.unwrap().contains("read-only"));
            assert_eq!(fs::read(&path).unwrap(), corrupt);
            assert_eq!(mtime_and_inode(&path), before);
            assert_eq!(
                fs::read_dir(tmp.path()).unwrap().count(),
                1,
                "no backup or temp file may be created"
            );
        }
    }

    #[test]
    fn it_serializes_to_zeroizing_string() {
        let node_identity = NodeIdentity::random(
            &mut rand::rng(),
            "/ip4/127.0.0.1/tcp/18141".parse().unwrap(),
            PeerFeatures::COMMUNICATION_NODE,
        );
        let serialized: Zeroizing<String> = serialize_to_json(&node_identity).unwrap();
        assert!(serialized.contains("public_key"));
    }

    #[test]
    fn public_key_mismatch_fails_to_load() {
        let (_dir, path) = temp_path();
        let node_identity = NodeIdentity::random(
            &mut rand::rng(),
            "/ip4/127.0.0.1/tcp/18141".parse().unwrap(),
            PeerFeatures::COMMUNICATION_NODE,
        );
        save_as_json(&path, &node_identity).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let other_pk = CommsPublicKey::from_secret_key(&tari_comms::types::CommsSecretKey::random(&mut rand::rng()));
        let tampered = content.replace(&node_identity.public_key().to_hex(), &other_pk.to_hex());
        fs::write(&path, tampered.as_bytes()).unwrap();

        let err = load_node_identity(&path, TransportType::Tcp, true).unwrap_err();
        assert!(matches!(err, IdentityError::PublicKeyMismatch));

        let original_tampered_bytes = fs::read(&path).unwrap();
        let err = setup_node_identity(
            &path,
            Vec::new(),
            true,
            PeerFeatures::COMMUNICATION_NODE,
            TransportType::Tcp,
            true,
        )
        .unwrap_err();
        assert!(matches!(err.exit_code, ExitCode::ConfigError));
        assert_eq!(
            fs::read(&path).unwrap(),
            original_tampered_bytes,
            "an inconsistent identity must never be replaced, even when create_id is true"
        );
    }

    #[test]
    fn node_id_mismatch_fails_to_load() {
        let (_dir, path) = temp_path();
        let node_identity = NodeIdentity::random(
            &mut rand::rng(),
            "/ip4/127.0.0.1/tcp/18141".parse().unwrap(),
            PeerFeatures::COMMUNICATION_NODE,
        );
        save_as_json(&path, &node_identity).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let other_pk = CommsPublicKey::from_secret_key(&tari_comms::types::CommsSecretKey::random(&mut rand::rng()));
        let other_node_id = NodeId::from_key(&other_pk);
        let tampered = content.replace(&node_identity.node_id().to_hex(), &other_node_id.to_hex());
        fs::write(&path, tampered.as_bytes()).unwrap();

        let err = load_node_identity(&path, TransportType::Tcp, true).unwrap_err();
        assert!(matches!(err, IdentityError::NodeIdMismatch));
    }

    #[test]
    fn invalid_stored_signature_is_replaced_without_changing_identity() {
        let (_dir, path) = temp_path();
        let node_identity = NodeIdentity::random(
            &mut rand::rng(),
            "/ip4/127.0.0.1/tcp/18141".parse().unwrap(),
            PeerFeatures::COMMUNICATION_NODE,
        );
        node_identity.sign();
        save_as_json(&path, &node_identity).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let tampered = content.replace("18141", "18142");
        assert_ne!(content, tampered, "Tampered content should differ from original");
        fs::write(&path, tampered.as_bytes()).unwrap();

        let loaded = load_node_identity(&path, TransportType::Tcp, true).unwrap();
        assert_eq!(loaded.public_key(), node_identity.public_key());
        assert_eq!(loaded.node_id(), node_identity.node_id());
        assert_ne!(
            fs::read_to_string(&path).unwrap(),
            tampered,
            "the invalid signature must be replaced on disk"
        );
        loaded
            .identity_signature_read()
            .as_ref()
            .unwrap()
            .verify(loaded.public_key(), loaded.features(), &loaded.public_addresses())
            .unwrap();
    }

    #[test]
    fn failed_rename_cleans_up_unique_temp_file() {
        let dir = owner_only_tempdir();
        let target_dir = dir.path().join("identity.json");
        fs::create_dir_all(&target_dir).unwrap();

        // `target_dir` is a directory, so `write_identity_temp_file` succeeds and `fs::rename` fails (`EISDIR`),
        // exercising the post-write cleanup path.
        let err = write_identity_file(&target_dir, b"// hdr\n", b"{}").unwrap_err();
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
        assert!(
            !tmp_path(&target_dir).exists(),
            "failed rename must remove its temporary file"
        );
    }

    #[test]
    fn save_does_not_touch_another_process_temp_file() {
        let (_dir, path, _id) = fresh_identity_file(false);
        let other_tmp = identity_temp_path(&path, std::process::id().wrapping_add(1));
        fs::write(&other_tmp, b"other process").unwrap();

        load_node_identity(&path, TransportType::Tcp, true).unwrap();

        assert_eq!(fs::read(&other_tmp).unwrap(), b"other process");
        assert!(!tmp_path(&path).exists());
    }
}

#[cfg(all(test, target_family = "windows"))]
mod windows_test {
    use super::{log_capture::with_captured_logs, *};

    #[test]
    fn permission_warning_is_logged_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.json");

        let ((), logs) = with_captured_logs(|| {
            for _ in 0..3 {
                save_as_json(&path, &"identity").unwrap();
                assert_eq!(
                    load_from_json::<_, String>(&path, true).unwrap().as_deref(),
                    Some("identity")
                );
            }
        });

        let warnings = logs
            .iter()
            .filter(|(level, _, msg)| *level == Level::Warn && msg.contains("permissions are not enforced"))
            .count();
        assert_eq!(warnings, 1, "{logs:?}");
    }
}
