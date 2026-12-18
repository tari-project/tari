//  Copyright 2022. The Tari Project
//
//  Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
//  following conditions are met:
//
//  1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
//  disclaimer.
//
//  2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
//  following disclaimer in the documentation and/or other materials provided with the distribution.
//
//  3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
//  products derived from this software without specific prior written permission.
//
//  THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
//  INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
//  DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
//  SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//  SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
//  WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
//  USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use std::{
    fmt::{Debug, Display, Formatter},
    path::PathBuf,
    str::FromStr,
    time::Duration,
};

use chrono::{DateTime, Utc};
use clap::{Args, Parser, Subcommand};
use minotari_app_utilities::{common_cli_args::CommonCliArgs, utilities::UniPublicKey};
use tari_common::configuration::{ConfigOverrideProvider, Network};
use tari_common_types::{
    epoch::VnEpoch,
    seeds::seed_words::SeedWords,
    tari_address::TariAddress,
    types::{CompressedCommitment, FixedHash},
};
use tari_comms::multiaddr::Multiaddr;
use tari_transaction_components::tari_amount::{self, MicroMinotari};
use tari_utilities::{
    SafePassword,
    hex::{Hex, HexError},
};
use thiserror::Error;

#[derive(Parser, Debug)]
#[clap(author, version, about, long_about = None)]
#[clap(propagate_version = true)]
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    #[clap(flatten)]
    pub common: CommonCliArgs,
    /// Supply the password for the console wallet. It's very bad security practice to provide the password on the
    /// command line, since it's visible using `ps ax` from anywhere on the system, so always use the env var where
    /// possible.
    #[clap(long, env = "MINOTARI_WALLET_PASSWORD", hide_env_values = true)]
    pub password: Option<SafePassword>,
    /// Change the password for the console wallet and exit
    #[clap(long, alias = "update-password")]
    pub change_password: bool,
    /// Force wallet recovery
    #[clap(long, alias = "recover")]
    pub recovery: bool,
    /// Supply the optional wallet seed words for recovery. They should be in one string space separated, e.g.
    /// MINOTARI_WALLET_SEED_WORDS="seed1 seed2 ...". The seed words give full control of the wallet's funds. It's
    /// very bad security practice to provide them on the command line, since they're visible using `ps ax` from
    /// anywhere on the system, so always use the env var where possible.
    #[clap(
        long,
        alias = "seed-words",
        env = "MINOTARI_WALLET_SEED_WORDS",
        hide_env_values = true
    )]
    pub seed_words: Option<SeedWords>,
    /// Supply the optional file name to save the wallet seed words into. Written owner-only (0600) on unix; the file
    /// contains secret material. Use a directory only you can write to.
    #[clap(long, aliases = &["seed_words_file_name", "seed-words-file"])]
    pub seed_words_file_name: Option<PathBuf>,
    /// Run in non-interactive mode, with no UI.
    #[clap(short, long, alias = "non-interactive")]
    pub non_interactive_mode: bool,
    /// Path to input file of commands
    #[clap(short, long, aliases = &["input", "script"])]
    pub input_file: Option<PathBuf>,
    /// Single input command
    #[clap(long)]
    pub command: Option<String>,
    /// Wallet notify script
    #[clap(long, alias = "notify")]
    pub wallet_notify: Option<PathBuf>,
    /// Automatically exit wallet command/script mode when done
    #[clap(long, alias = "auto-exit")]
    pub command_mode_auto_exit: bool,
    #[clap(long, env = "MINOTARI_WALLET_ENABLE_GRPC", alias = "enable-grpc")]
    pub grpc_enabled: bool,
    #[clap(long, env = "MINOTARI_WALLET_GRPC_ADDRESS")]
    pub grpc_address: Option<String>,
    #[clap(subcommand)]
    pub command2: Option<CliCommands>,
    #[clap(long, alias = "profile")]
    pub profile_with_tokio_console: bool,
    /// Supply the private view key (hex) to create a read-only wallet. The view key reveals every incoming
    /// transaction of the wallet. It's very bad security practice to provide it on the command line, since it's
    /// visible using `ps ax` from anywhere on the system, so always use the env var where possible.
    #[clap(long, env = "MINOTARI_WALLET_VIEW_PRIVATE_KEY", hide_env_values = true)]
    pub view_private_key: Option<String>,
    /// Supply the public spend key (hex) to create a read-only wallet, together with the private view key.
    #[clap(long, env = "MINOTARI_WALLET_SPEND_KEY", hide_env_values = true)]
    pub spend_key: Option<String>,
    #[clap(long)]
    pub birthday: Option<u16>,
    /// Path to the libtor data directory
    #[clap(short = 'z', long)]
    pub libtor_data_dir: Option<PathBuf>,
    /// Directory where burn proof files are written after a burn transaction completes. If relative, resolved against
    /// base-dir. Defaults to the platform shared data directory (e.g. ~/.local/share/tari/burn_proofs).
    #[clap(long, alias = "burn-proof-out")]
    pub burn_proof_out: Option<PathBuf>,
    /// Skip wallet recovery
    #[clap(long)]
    pub skip_recovery: bool,
    /// Print all TARI_* and MINOTARI_* environment variables and exit.
    /// Useful for verifying which environment variables are set before starting the wallet.
    #[clap(long)]
    pub print_env: bool,
    /// Install SIGINT/SIGTERM termination signal handlers in gRPC mode.
    /// Set to true by the binary entrypoints (main.rs and run_wallet); skipped by clap and left
    /// false when executed in-process (e.g. cucumber integration tests).
    #[clap(skip)]
    pub install_grpc_signal_handler: bool,
}

impl ConfigOverrideProvider for Cli {
    /// Get the configuration property overrides for the given network. In case of duplicates, the final override
    /// added to the list will have preference.
    fn get_config_property_overrides(&self, network: &Network) -> Vec<(String, String)> {
        // Config file overrides
        let mut overrides = vec![("wallet.network".to_string(), network.to_string())];
        overrides.push(("wallet.override_from".to_string(), network.to_string()));
        overrides.push(("p2p.seeds.override_from".to_string(), network.to_string()));
        // Command-line overrides
        let command_line_overrides = self.common.get_config_property_overrides(network);
        command_line_overrides.iter().for_each(|(k, v)| {
            replace_or_add_override(&mut overrides, k, v);
        });
        // Logical overrides based on command-line flags - Either of these configs enable grpc
        if let Some(ref addr) = self.grpc_address {
            replace_or_add_override(&mut overrides, "wallet.grpc_enabled", "true");
            replace_or_add_override(&mut overrides, "wallet.grpc_address", addr);
        } else if self.grpc_enabled {
            replace_or_add_override(&mut overrides, "wallet.grpc_enabled", "true");
        } else {
            // GRPC is disabled
        }
        if let Some(ref path) = self.burn_proof_out {
            replace_or_add_override(
                &mut overrides,
                "wallet.transactions.burn_proof_output_dir",
                &path.display().to_string(),
            );
        }
        overrides
    }
}

fn replace_or_add_override(overrides: &mut Vec<(String, String)>, key: &str, value: &str) {
    if let Some(index) = overrides.iter().position(|(k, _)| k == key) {
        overrides.remove(index);
    }
    overrides.push((key.to_string(), value.to_string()));
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand, Clone)]
pub enum CliCommands {
    GetBalance,
    PreMineSpendGetOutputStatus,
    PreMineStart(PreMineStartSessionArgs),
    PreMineStartParty(PreMineSpendPartyDetailsArgs),
    PreMineEncumber(PreMineSpendEncumberAggregateUtxoArgs),
    PreMineSigs(PreMineSpendInputOutputSigArgs),
    PreMineSpendTx(PreMineSpendAggregateTransactionArgs),
    PreMineSpendBackupUtxo(PreMineSpendBackupUtxoArgs),
    SendOneSidedToStealthAddress(SendMinotariArgs),
    ReplaceByFee(ReplaceByFeeArgs),
    UserPayForFee(UserPayForFeeArgs),
    MakeItRain(MakeItRainArgs),
    CoinSplit(CoinSplitArgs),
    Whois(WhoisArgs),
    ExportUtxos(ExportUtxosArgs),
    ExportTx(ExportTxArgs),
    ImportTx(ImportTxArgs),
    ExportSpentUtxos(ExportUtxosArgs),
    CountUtxos,
    InitShaAtomicSwap(SendMinotariArgs),
    FinaliseShaAtomicSwap(FinaliseShaAtomicSwapArgs),
    ClaimShaAtomicSwapRefund(ClaimShaAtomicSwapRefundArgs),
    RegisterValidatorNode(RegisterValidatorNodeArgs),
    CreateTlsCerts(CreateTlsCertsArgs),
    Sync(SyncArgs),
    ExportViewKeyAndSpendKey(ExportViewKeyAndSpendKeyArgs),
    ImportPaperWallet(ImportPaperWalletArgs),

    GetMultisigUtxoData(GetMultisigUtxoDataArgs),
    /// Spend a multisig UTXO with the co-signers' signatures. The signatures do not cover the recipient, amount or
    /// fee: whoever holds enough of them decides where the funds go
    SendMultisigUtxo(SendMultisigUtxoArgs),
    /// Create an m-of-n multisig UTXO. Co-signers' signatures will cover only its script message, so whoever later
    /// holds enough of them decides where the funds go
    CreateMultisigUtxo(CreateMultisigUtxoArgs),

    ShowPayRef(ShowPayRefArgs),
    FindPayRef(FindPayRefArgs),
    ListTx,

    /// Prepare an m-of-n multisig deposit for offline signing. Co-signers' signatures will cover only its script
    /// message, so whoever later holds enough of them decides where the funds go
    PrepareDepositMultisigTransaction(PrepareDepositMultisigTransactionArgs),
    /// Prepare a multisig withdrawal for offline signing. The co-signers' signatures do not cover the recipient,
    /// amount or fee: whoever holds enough of them decides where the funds go
    PrepareWithdrawMultisigTransaction(PrepareWithdrawMultisigTransactionArgs),

    PrepareOneSidedTransactionForSigning(PrepareOneSidedTransactionForSigningArgs),
    SignOneSidedTransaction(SignOneSidedTransactionArgs),

    SignOneSidedDepositMultisigTransaction(SignOneSidedTransactionArgs),
    SignOneSidedWithdrawMultisigTransaction(SignOneSidedTransactionArgs),

    BroadcastSignedOneSidedTransaction(BroadcastSignedOneSidedTransactionArgs),

    /// Import the offline signer's payload key, so prepared payloads are signed with it instead of the view key
    ImportPayloadKey(ImportPayloadKeyArgs),
    /// Remove the imported payload key, so prepared payloads are signed with the view key again
    ClearPayloadKey,

    SignMessage(SignMessageArgs),
    /// Co-sign a multisig UTXO's script message. The signature lets whoever builds the spending transaction send the
    /// funds of any output whose script has this message and your key, anywhere. Take the message from an output you
    /// know independently; --output-hash checks that output with the base node. Handle the signature, in the file or
    /// on stdout, as sensitive
    SignScriptMessage(SignScriptMessageArgs),
    RescanWallet(RescanWalletArgs),
    ExportAudit(ExportAuditArgs),
    DebugTransaction(DebugTransactionArgs),
    ValidateTransaction(ValidateTransactionArgs),
    ValidateOutputs(ValidateOutputsArgs),
    RevalidateAllTransactions,
    RevalidateAllOutputs,
}

#[derive(Debug, Args, Clone)]
pub struct PrepareDepositMultisigTransactionArgs {
    #[clap(long)]
    pub amount: MicroMinotari,
    /// The number of required signatures
    #[clap(long)]
    pub party_number: u8,
    #[clap(long, num_args = 1..)]
    /// list of public keys of the parties involved in the multisig
    pub public_keys: Vec<UniPublicKey>,
    #[clap(long)]
    /// The recipient address of the multisig UTXO
    pub recipient_address: TariAddress,
    /// Hours the offline signer accepts the prepared payload for (default 24, at most 168, `MAX_PAYLOAD_LIFETIME`)
    #[clap(long, value_parser = clap::value_parser!(u64).range(1..=168))]
    pub payload_expiry_hours: Option<u64>,
}

#[derive(Debug, Args, Clone)]
pub struct PrepareWithdrawMultisigTransactionArgs {
    #[clap(long)]
    pub utxo_commitment: String,
    #[clap(short, long, value_parser = parse_hex, value_delimiter = ',', num_args = 1..)]
    pub schnorr_signatures: Vec<Vec<u8>>,
    #[clap(long)]
    /// The recipient address that will receive the funds
    pub recipient_address: TariAddress,
    /// Hours the offline signer accepts the prepared payload for (default 24, at most 168, `MAX_PAYLOAD_LIFETIME`)
    #[clap(long, value_parser = clap::value_parser!(u64).range(1..=168))]
    pub payload_expiry_hours: Option<u64>,
}

#[derive(Debug, Args, Clone)]
pub struct PrepareOneSidedTransactionForSigningArgs {
    pub amount: MicroMinotari,
    pub destination: TariAddress,
    #[clap(short, long, default_value = "<No message>")]
    pub payment_id: String,
    #[clap(short, long)]
    pub output_file: PathBuf,
    /// Hours the offline signer accepts the prepared payload for (default 24, at most 168, `MAX_PAYLOAD_LIFETIME`)
    #[clap(long, value_parser = clap::value_parser!(u64).range(1..=168))]
    pub payload_expiry_hours: Option<u64>,
}

#[derive(Args, Clone)]
pub struct ImportPayloadKeyArgs {
    /// The payload key index given to `minotari_offline_signer export-payload-key`
    #[clap(long)]
    pub index: u64,
    /// The payload private key in hex. Visible in shell history and to `ps`; prefer --file
    #[clap(long, conflicts_with = "file", required_unless_present = "file")]
    pub key: Option<String>,
    /// The file written by `minotari_offline_signer export-payload-key --output`
    #[clap(long)]
    pub file: Option<PathBuf>,
}

/// Commands are echoed with `Debug`, so the private key is left out.
impl std::fmt::Debug for ImportPayloadKeyArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportPayloadKeyArgs")
            .field("index", &self.index)
            .field("key", &self.key.as_ref().map(|_| "<hidden>"))
            .field("file", &self.file)
            .finish()
    }
}

#[derive(Debug, Args, Clone)]
pub struct SignOneSidedTransactionArgs {
    #[clap(short, long)]
    pub input_file: PathBuf,
    #[clap(short, long)]
    pub output_file: PathBuf,
}

#[derive(Debug, Args, Clone)]
pub struct BroadcastSignedOneSidedTransactionArgs {
    #[clap(short, long)]
    pub input_file: PathBuf,
}

#[derive(Debug, Args, Clone)]
pub struct SignMessageArgs {
    /// The 32-byte message to be signed, in hex
    #[clap(long)]
    pub message: String,
    /// Optional output file path
    #[clap(short, long)]
    pub output_file: Option<PathBuf>,
    /// Optional sender offset public key to use for signing
    #[clap(long)]
    pub sender_offset_key: Option<UniPublicKey>,
}

#[derive(Debug, Args, Clone)]
pub struct SignScriptMessageArgs {
    /// The 32-byte script message to be signed, in hex
    #[clap(long)]
    pub message: String,
    /// Hash of the multisig UTXO being signed for. The wallet refuses to sign unless its base node has this output
    /// unspent with this message and your key; the signature is still valid for any output with the same message and
    /// key
    #[clap(long, value_parser = parse_fixed_hash)]
    pub output_hash: Option<FixedHash>,
    /// Commitment of the multisig UTXO being signed for. With --output-hash it must match the fetched output;
    /// without it, it is only printed, not checked
    #[clap(long, value_parser = parse_compressed_commitment)]
    pub utxo_commitment: Option<CompressedCommitment>,
    /// Optional output file path
    #[clap(short, long)]
    pub output_file: Option<PathBuf>,
    /// Optional sender offset public key to use for signing
    #[clap(long)]
    pub sender_offset_key: Option<UniPublicKey>,
}

#[derive(Debug, Args, Clone)]
pub struct SendMinotariArgs {
    pub amount: MicroMinotari,
    pub destination: TariAddress,
    #[clap(short, long, default_value = "<No message>")]
    pub payment_id: String,
}

#[derive(Debug, Args, Clone)]
pub struct ReplaceByFeeArgs {
    #[clap(short, long)]
    pub tx_id: u64,
    #[clap(short, long)]
    pub fee_increase: MicroMinotari,
}

#[derive(Debug, Args, Clone)]
pub struct UserPayForFeeArgs {
    #[clap(short, long)]
    pub tx_id: u64,
    pub fee: MicroMinotari,
    pub destination: TariAddress,
}

#[derive(Debug, Args, Clone)]
pub struct PreMineStartSessionArgs {
    #[clap(long, default_value = "1")]
    pub fee_per_gram: MicroMinotari,
    #[clap(long)]
    pub recipient_info: Vec<CliRecipientInfo>,
    #[clap(long)]
    pub verify_unspent_outputs: bool,
    #[clap(long)]
    pub use_pre_mine_input_file: bool,
}

#[derive(Debug, Args, Clone)]
pub struct CliRecipientInfo {
    pub output_indexes: Vec<usize>,
    pub recipient_address: TariAddress,
}

impl FromStr for CliRecipientInfo {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // Parse 'RecipientInfo' from "[<v1>,<v2>,<v3>]:<recipient_address>"
        if !s.contains(':') {
            return Err("Invalid 'recipient-info', could not find address separator ':'".to_string());
        }
        let parts: Vec<&str> = s.split(':').collect();
        if parts.len() != 2 {
            return Err(format!(
                "Invalid 'recipient-info', needs exactly 2 parts, found {}",
                parts.len()
            ));
        }

        // Parse output indexes
        if !parts.first().expect("Already checked").starts_with('[') &&
            !parts.first().expect("Already checked").ends_with(']')
        {
            return Err("Invalid 'recipient-info' part 1; array bounds must be indicated with '[' and ']'".to_string());
        }
        let binding = parts
            .first()
            .expect("Already checked")
            .replace("[", "")
            .replace("]", "");
        let parts_0 = binding.split(',').collect::<Vec<&str>>();
        let output_indexes = parts_0
            .iter()
            .map(|v| {
                v.parse()
                    .map_err(|e| format!("'recipient_info' - invalid output_index: {e}"))
            })
            .collect::<Result<Vec<usize>, String>>()?;

        // Parse recipient address
        let recipient_address = TariAddress::from_base58(parts.get(1).expect("Already checked"))
            .map_err(|e| format!("'recipient_info' - invalid recipient address: {e}"))?;

        Ok(CliRecipientInfo {
            output_indexes,
            recipient_address,
        })
    }
}

#[derive(Debug, Args, Clone)]
pub struct PreMineSpendPartyDetailsArgs {
    #[clap(long)]
    pub input_file: Option<String>,
    #[clap(long)]
    pub pre_mine_file_path: Option<PathBuf>,
    #[clap(long, default_value = "")]
    pub alias: String,
}

#[derive(Debug, Args, Clone)]
pub struct PreMineSpendEncumberAggregateUtxoArgs {
    #[clap(long, default_value = "")]
    pub session_id: String,
    #[clap(long)]
    pub member: Vec<String>,
    #[clap(long)]
    pub pre_mine_file_path: Option<PathBuf>,
    #[clap(short, long, default_value = "Spend pre-mine encumber aggregate UTXO")]
    pub payment_id: String,
}

#[derive(Debug, Args, Clone)]
pub struct PreMineSpendInputOutputSigArgs {
    #[clap(long, default_value = "")]
    pub session_id: String,
    #[clap(long)]
    pub pre_mine_file_path: Option<PathBuf>,
}

#[derive(Debug, Args, Clone)]
pub struct PreMineSpendAggregateTransactionArgs {
    #[clap(long, default_value = "")]
    pub session_id: String,
    #[clap(long)]
    pub member: Vec<String>,
}

#[derive(Debug, Args, Clone)]
pub struct PreMineSpendBackupUtxoArgs {
    #[clap(long, default_value = "1")]
    pub fee_per_gram: MicroMinotari,
    #[clap(long)]
    pub output_index: usize,
    #[clap(long)]
    pub recipient_address: TariAddress,
    #[clap(long)]
    pub pre_mine_file_path: Option<PathBuf>,
    #[clap(short, long, default_value = "Spend pre-mine backup UTXO")]
    pub payment_id: String,
}

#[derive(Debug, Args, Clone)]
pub struct MakeItRainArgs {
    pub destination: TariAddress,
    #[clap(short, long, alias="amount", default_value_t = tari_amount::T)]
    pub start_amount: MicroMinotari,
    #[clap(short, long, alias = "tps", default_value_t = 25.0)]
    pub transactions_per_second: f64,
    #[clap(short, long, value_parser = parse_duration, default_value = "60")]
    pub duration: Duration,
    #[clap(long, default_value_t=tari_amount::T)]
    pub increase_amount: MicroMinotari,
    #[clap(long, value_parser = parse_start_time)]
    pub start_time: Option<DateTime<Utc>>,
    #[clap(long, alias = "stealth-one-sided")]
    pub one_sided: bool,
    #[clap(short, long, default_value = "Make it rain")]
    pub payment_id: String,
}

impl MakeItRainArgs {
    pub const fn transaction_type(&self) -> MakeItRainTransactionType {
        MakeItRainTransactionType::StealthOneSided
    }
}

#[derive(Debug, Clone, Copy)]
pub enum MakeItRainTransactionType {
    StealthOneSided,
}

impl Display for MakeItRainTransactionType {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

fn parse_start_time(arg: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    let mut start_time = Utc::now();
    if !arg.is_empty() && arg.to_uppercase() != "NOW" {
        start_time = arg.parse()?;
    }
    Ok(start_time)
}

fn parse_duration(arg: &str) -> Result<std::time::Duration, std::num::ParseIntError> {
    let seconds = arg.parse()?;
    Ok(std::time::Duration::from_secs(seconds))
}

#[derive(Debug, Args, Clone)]
pub struct CoinSplitArgs {
    pub amount_per_split: MicroMinotari,
    pub num_splits: usize,
    #[clap(short, long, default_value = "1")]
    pub fee_per_gram: MicroMinotari,
    #[clap(short, long, default_value = "Coin split")]
    pub payment_id: String,
}

#[derive(Debug, Args, Clone)]
pub struct WhoisArgs {
    pub public_key: UniPublicKey,
}

/// Exports carry no private keys. A wallet output's script key is `H("script key", mask) + alpha`, so exporting the
/// commitment mask and script private key of even one output would hand over the wallet's spend key.
#[derive(Debug, Args, Clone)]
pub struct ExportUtxosArgs {
    #[clap(short, long)]
    pub output_file: Option<PathBuf>,
}

#[derive(Debug, Args, Clone)]
pub struct ExportTxArgs {
    pub tx_id: u64,
    #[clap(short, long)]
    pub output_file: Option<PathBuf>,
}

#[derive(Debug, Args, Clone)]
pub struct ExportViewKeyAndSpendKeyArgs {
    /// Written owner-only (0600) on unix; the file contains secret material. Use a directory only you can write to.
    #[clap(short, long)]
    pub output_file: Option<PathBuf>,
}

fn parse_utc_datetime(arg: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    if arg.to_uppercase() == "NOW" {
        return Ok(Utc::now());
    }
    // Try RFC3339 first, then a few common formats
    if let Ok(dt) = DateTime::parse_from_rfc3339(arg) {
        return Ok(dt.with_timezone(&Utc));
    }
    for fmt in &["%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d"] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(arg, fmt) {
            return Ok(dt.and_utc());
        }
        if let Ok(d) = chrono::NaiveDate::parse_from_str(arg, fmt) {
            return Ok(d.and_hms_opt(0, 0, 0).expect("valid hms").and_utc());
        }
    }
    // Trigger a parse error by parsing with rfc3339 to return the right error type
    DateTime::parse_from_rfc3339(arg).map(|dt| dt.with_timezone(&Utc))
}

#[derive(Debug, Args, Clone)]
pub struct ExportAuditArgs {
    /// Output file path for the audit CSV
    #[clap(short, long)]
    pub output_file: PathBuf,
    /// Optional start date/time filter (RFC3339, e.g. "2021-01-01T00:00:00Z" or "2021-01-01")
    #[clap(long, value_parser = parse_utc_datetime)]
    pub start_date: Option<DateTime<Utc>>,
    /// Optional end date/time filter (RFC3339, e.g. "2021-12-31T23:59:59Z" or "2021-12-31")
    #[clap(long, value_parser = parse_utc_datetime)]
    pub end_date: Option<DateTime<Utc>>,
    /// Conversion rate from XTM to the selected fiat currency (e.g. 3130.0)
    #[clap(long)]
    pub conversion_rate: Option<f64>,
    /// Fiat currency ticker for conversion (default: USD)
    #[clap(long, default_value = "USD")]
    pub currency: String,
}

#[derive(Debug, Args, Clone)]
pub struct ImportPaperWalletArgs {
    #[clap(short, long, default_value = "")]
    pub seed_words: String,
    #[clap(short, long, default_value = "")]
    pub cipher_seed: String,
    #[clap(short, long, default_value = "")]
    pub passphrase: String,
}

#[derive(Debug, Args, Clone)]
pub struct ImportTxArgs {
    #[clap(short, long)]
    pub input_file: PathBuf,
}

#[derive(Debug, Args, Clone)]
pub struct SetBaseNodeArgs {
    pub public_key: UniPublicKey,
    pub address: Multiaddr,
}

#[derive(Debug, Error, PartialEq)]
enum CliParseError {
    #[error("Could not convert into hex: `{0}`")]
    HexError(String),
}

impl From<HexError> for CliParseError {
    fn from(e: HexError) -> Self {
        CliParseError::HexError(e.to_string())
    }
}

#[derive(Debug, Args, Clone)]
pub struct FinaliseShaAtomicSwapArgs {
    #[clap(short, long, value_parser = parse_hex, required = true)]
    pub output_hash: Vec<Vec<u8>>,
    #[clap(long)]
    pub pre_image: UniPublicKey,
    #[clap(short, long, default_value = "Claimed HTLC atomic swap")]
    pub payment_id: String,
}

fn parse_hex(s: &str) -> Result<Vec<u8>, CliParseError> {
    Vec::<u8>::from_hex(s).map_err(|e| CliParseError::HexError(format!("{e}")))
}

#[derive(Debug, Args, Clone)]
pub struct ClaimShaAtomicSwapRefundArgs {
    #[clap(short, long, value_parser = parse_hex, required = true)]
    pub output_hash: Vec<Vec<u8>>,
    #[clap(short, long, default_value = "Claimed HTLC atomic swap refund")]
    pub payment_id: String,
}

#[derive(Debug, Args, Clone)]
pub struct RegisterValidatorNodeArgs {
    pub amount: MicroMinotari,
    pub validator_node_public_key: UniPublicKey,
    pub validator_node_public_nonce: UniPublicKey,
    #[clap(long, value_parser = parse_hex, required = true)]
    pub validator_node_signature: Vec<Vec<u8>>,
    pub validator_node_claim_public_key: UniPublicKey,
    /// The max epoch the validator node signed
    pub epoch: VnEpoch,
    /// The min epoch the validator node signed
    #[clap(long)]
    pub min_epoch: VnEpoch,
    #[clap(long, value_parser = parse_hex, required = false)]
    pub sidechain_deployment_key: Vec<Vec<u8>>,
    #[clap(short, long, default_value = "Registering VN")]
    pub payment_id: String,
}

#[derive(Debug, Args, Clone)]
pub struct SyncArgs {
    #[clap(short, long, default_value = "0")]
    pub sync_to_height: u64,
}

#[derive(Debug, Args, Clone)]
pub struct ShowPayRefArgs {
    pub transaction_id: u64,
}

#[derive(Debug, Args, Clone)]
pub struct FindPayRefArgs {
    pub payment_reference_hex: String,
}

// Helper function to parse CompressedCommitment from hex string
fn parse_compressed_commitment(s: &str) -> Result<CompressedCommitment, String> {
    CompressedCommitment::from_hex(s).map_err(|e| format!("Invalid CompressedCommitment: {}", e))
}

fn parse_fixed_hash(s: &str) -> Result<FixedHash, String> {
    FixedHash::from_hex(s).map_err(|e| format!("Invalid hash: {}", e))
}

#[derive(Debug, Args, Clone)]
pub struct SendMultisigUtxoArgs {
    #[clap(long, value_parser = parse_compressed_commitment)]
    //  The commitment of the multisig UTXO
    pub utxo_commitment: CompressedCommitment,
    #[clap(long)]
    // The recipient address of the multisig UTXO
    pub recipient_address: TariAddress,

    // signatures
    #[clap(short, long, value_parser = parse_hex, value_delimiter = ',', num_args = 1..)]
    pub schnorr_signatures: Vec<Vec<u8>>,
}

#[derive(Debug, Args, Clone)]
pub struct GetMultisigUtxoDataArgs {
    //  The commitment of the multisig UTXO
    #[clap(long, value_parser = parse_compressed_commitment)]
    pub utxo_commitment: CompressedCommitment,

    #[clap(short, long)]
    pub output_file: Option<PathBuf>,
}

#[derive(Debug, Args, Clone)]
pub struct CreateMultisigUtxoArgs {
    #[clap(long)]
    //  amount on microtari
    pub amount: MicroMinotari,

    // How many signatures are required to spend the multisig UTXO
    #[clap(long, default_value = "2")]
    pub party_number: u8,

    #[clap(long, num_args = 1..)]
    // list of public keys of the parties involved in the multisig
    pub public_keys: Vec<UniPublicKey>,

    #[clap(long)]
    // The recipient address of the multisig UTXO
    pub recipient_address: TariAddress,
}

#[derive(Debug, Args, Clone)]
pub struct DebugTransactionArgs {
    pub tx_id: u64,
}

#[derive(Debug, Args, Clone)]
pub struct ValidateTransactionArgs {
    pub tx_id: u64,
}

#[derive(Debug, Args, Clone)]
pub struct RescanWalletArgs {
    #[clap(short, long, default_value = "0")]
    pub from_height: u64,
}

#[derive(Debug, Args, Clone)]
pub struct ValidateOutputsArgs {
    /// Hex-encoded commitments of outputs to validate
    #[clap(long, num_args = 1.., required = true)]
    pub commitments: Vec<String>,
}

#[derive(Debug, Args, Clone, Default)]
pub struct CreateTlsCertsArgs {
    /// Renew the leaf certificate while retaining the existing CA. Note: --renew-leaf keeps the same CA, so it handles
    /// certificate expiry but not a leaked config directory (which requires full regeneration).
    #[clap(long)]
    pub renew_leaf: bool,
    /// DNS names or IP addresses for the leaf certificate (replaces existing SANs when used with --renew-leaf)
    #[clap(long = "san")]
    pub sans: Vec<String>,
}
