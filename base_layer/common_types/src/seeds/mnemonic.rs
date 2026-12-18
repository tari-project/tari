// Copyright 2019 The Tari Project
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

use std::{cmp::Ordering, slice::Iter};

use serde::{Deserialize, Serialize};
use strum_macros::{Display, EnumString};
use tari_utilities::{
    Hidden,
    SafePassword,
    bit::{bytes_to_bits, checked_bits_to_uint},
};
use unicode_normalization::UnicodeNormalization;

use crate::seeds::{
    diacritics::*,
    error::{CipherError, MnemonicError},
    mnemonic_wordlists::*,
    seed_words::SeedWords,
};

/// The Mnemonic system simplifies the encoding and decoding of a secret key into and from a Mnemonic word sequence
/// It can autodetect the language of the Mnemonic word sequence

#[derive(Clone, Debug, PartialEq, Eq, EnumString, Display, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MnemonicLanguage {
    ChineseSimplified,
    English,
    French,
    Italian,
    Japanese,
    Korean,
    Spanish,
}

impl MnemonicLanguage {
    /// Detects the mnemonic language of a specific word by searching all defined mnemonic word lists
    pub fn from(mnemonic_word: &str) -> Result<MnemonicLanguage, MnemonicError> {
        let words = SeedWords::new(vec![Hidden::hide(mnemonic_word.to_string())]);
        MnemonicLanguage::detect_language(&words)
    }

    /// Returns an iterator for the MnemonicLanguage enum group to allow iteration over all defined languages
    pub fn iterator() -> Iter<'static, MnemonicLanguage> {
        static MNEMONIC_LANGUAGES: [MnemonicLanguage; 7] = [
            MnemonicLanguage::ChineseSimplified,
            MnemonicLanguage::English,
            MnemonicLanguage::French,
            MnemonicLanguage::Italian,
            MnemonicLanguage::Japanese,
            MnemonicLanguage::Korean,
            MnemonicLanguage::Spanish,
        ];
        MNEMONIC_LANGUAGES.iter()
    }

    /// Returns the mnemonic word list count for the specified language
    pub fn word_count(language: &MnemonicLanguage) -> usize {
        match language {
            MnemonicLanguage::ChineseSimplified => MNEMONIC_CHINESE_SIMPLIFIED_WORDS.len(),
            MnemonicLanguage::English => MNEMONIC_ENGLISH_WORDS.len(),
            MnemonicLanguage::French => MNEMONIC_FRENCH_WORDS.len(),
            MnemonicLanguage::Italian => MNEMONIC_ITALIAN_WORDS.len(),
            MnemonicLanguage::Japanese => MNEMONIC_JAPANESE_WORDS.len(),
            MnemonicLanguage::Korean => MNEMONIC_KOREAN_WORDS.len(),
            MnemonicLanguage::Spanish => MNEMONIC_SPANISH_WORDS.len(),
        }
    }

    /// Detects the language of a list of words
    pub fn detect_language(words: &SeedWords) -> Result<MnemonicLanguage, MnemonicError> {
        let count = words.len();
        match count.cmp(&1) {
            Ordering::Less => {
                return Err(MnemonicError::UnknownLanguage);
            },
            Ordering::Equal => {
                let word = words.get_word(0)?;
                for language in MnemonicLanguage::iterator() {
                    if find_mnemonic_index_from_word(word, *language).is_some() {
                        return Ok(*language);
                    }
                }
                return Err(MnemonicError::UnknownLanguage);
            },
            Ordering::Greater => {
                for word_ind in 0..words.len() {
                    let word = words.get_word(word_ind)?;
                    let mut languages = Vec::with_capacity(MnemonicLanguage::iterator().len());
                    // detect all languages in which a word falls into
                    for language in MnemonicLanguage::iterator() {
                        if find_mnemonic_index_from_word(word, *language).is_some() {
                            languages.push(*language);
                        }
                    }
                    // check if at least one of the languages is consistent for all other words against languages
                    // yielded from the initial word for this iteration
                    for language in languages {
                        let mut consistent = true;
                        for compare_ind in 0..words.len() {
                            let compare = words.get_word(compare_ind)?;
                            if compare != word && find_mnemonic_index_from_word(compare, language).is_none() {
                                consistent = false;
                            }
                        }
                        if consistent {
                            return Ok(language);
                        }
                    }
                }
            },
        }

        Err(MnemonicError::UnknownLanguage)
    }
}

/// Longest input word accepted, in bytes. The longest stored word is 33 bytes and its full-width or NFC forms stay
/// well below this, so longer input cannot match and is rejected before the 11x NFKD buffer is reserved
const MAX_MNEMONIC_WORD_BYTES: usize = 128;

/// Finds and returns the index of a specific word in a mnemonic word list defined by the specified language
fn find_mnemonic_index_from_word(word: &str, language: MnemonicLanguage) -> Option<usize> {
    // Trimmed first so surrounding padding does not count toward the length cap
    let word = word.trim();
    if word.len() > MAX_MNEMONIC_WORD_BYTES {
        return None;
    }
    // The Korean and part of the Japanese word lists are stored decomposed, and BIP-39 specifies NFKD, so NFC and
    // compatibility forms (e.g. full-width Latin) must be normalised before the lookup
    // NFKD expands UTF-8 by at most 11x (Unicode normalization FAQ); sized up front so the buffer never reallocates
    // and leaves an unzeroized copy behind
    let mut decomposed = Hidden::hide(String::with_capacity(word.len().saturating_mul(11)));
    // NFKD turns Unicode spaces and spacing accents (e.g. U+00B4) into ASCII spaces, and no stored word has whitespace
    decomposed
        .reveal_mut()
        .extend(word.nfkd().filter(|c| !c.is_whitespace()));
    let normalised = Hidden::hide(decomposed.reveal().to_lowercase());
    let search_result = match language {
        // Search through languages are ordered according to the predominance (number of speakers in the world) of that
        // language
        MnemonicLanguage::ChineseSimplified => {
            MNEMONIC_CHINESE_SIMPLIFIED_WORDS.binary_search(&normalised.reveal().as_str())
        },
        MnemonicLanguage::English => {
            MNEMONIC_ENGLISH_WORDS.binary_search(&remove_diacritics(normalised.reveal()).reveal().as_str())
        },
        MnemonicLanguage::French => {
            MNEMONIC_FRENCH_WORDS.binary_search(&remove_diacritics(normalised.reveal()).reveal().as_str())
        },
        MnemonicLanguage::Italian => {
            MNEMONIC_ITALIAN_WORDS.binary_search(&remove_diacritics(normalised.reveal()).reveal().as_str())
        },
        MnemonicLanguage::Japanese => MNEMONIC_JAPANESE_WORDS.binary_search(&normalised.reveal().as_str()),
        MnemonicLanguage::Korean => MNEMONIC_KOREAN_WORDS.binary_search(&normalised.reveal().as_str()),
        MnemonicLanguage::Spanish => {
            MNEMONIC_SPANISH_WORDS.binary_search(&remove_diacritics(normalised.reveal()).reveal().as_str())
        },
    };
    search_result.ok()
}

/// Finds and returns the word for a specific index in a mnemonic word list defined by the specified language
fn find_mnemonic_word_from_index(index: usize, language: MnemonicLanguage) -> Result<Hidden<String>, MnemonicError> {
    Ok(match language {
        // Select word according to specified language
        MnemonicLanguage::ChineseSimplified => Hidden::hide(
            MNEMONIC_CHINESE_SIMPLIFIED_WORDS
                .get(index)
                .ok_or(MnemonicError::IndexOutOfBounds)?
                .to_string(),
        ),
        MnemonicLanguage::English => Hidden::hide(
            MNEMONIC_ENGLISH_WORDS
                .get(index)
                .ok_or(MnemonicError::IndexOutOfBounds)?
                .to_string(),
        ),
        MnemonicLanguage::French => Hidden::hide(
            MNEMONIC_FRENCH_WORDS
                .get(index)
                .ok_or(MnemonicError::IndexOutOfBounds)?
                .to_string(),
        ),
        MnemonicLanguage::Italian => Hidden::hide(
            MNEMONIC_ITALIAN_WORDS
                .get(index)
                .ok_or(MnemonicError::IndexOutOfBounds)?
                .to_string(),
        ),
        MnemonicLanguage::Japanese => Hidden::hide(
            MNEMONIC_JAPANESE_WORDS
                .get(index)
                .ok_or(MnemonicError::IndexOutOfBounds)?
                .to_string(),
        ),
        MnemonicLanguage::Korean => Hidden::hide(
            MNEMONIC_KOREAN_WORDS
                .get(index)
                .ok_or(MnemonicError::IndexOutOfBounds)?
                .to_string(),
        ),
        MnemonicLanguage::Spanish => Hidden::hide(
            MNEMONIC_SPANISH_WORDS
                .get(index)
                .ok_or(MnemonicError::IndexOutOfBounds)?
                .to_string(),
        ),
    })
}

/// Converts a vector of bytes to a sequence of mnemonic words using the specified language
pub fn from_bytes(bytes: &[u8], language: MnemonicLanguage) -> Result<SeedWords, MnemonicError> {
    let mut bits = Hidden::hide(bytes_to_bits(bytes));

    // Pad with zeros if length not divisible by 11
    let group_bit_count = 11;
    let mut padded_size = bits.reveal().len() / group_bit_count;
    if !bits.reveal().len().is_multiple_of(group_bit_count) {
        padded_size = padded_size.saturating_add(1);
    }
    padded_size = padded_size.saturating_mul(group_bit_count);
    bits.reveal_mut().resize(padded_size, false);

    // Group each set of 11 bits to form one mnemonic word
    let mut mnemonic_sequence: Vec<Hidden<String>> = Vec::new();
    for i in 0..bits.reveal().len() / group_bit_count {
        let start_index = i.saturating_mul(group_bit_count);
        let stop_index = start_index.saturating_add(group_bit_count);
        let sub_v = bits.reveal().get(start_index..stop_index).expect("Slice should exist");
        let word_index = checked_bits_to_uint(sub_v).ok_or(MnemonicError::BitsToIntConversion)?;
        let mnemonic_word = find_mnemonic_word_from_index(word_index, language)?;
        mnemonic_sequence.push(mnemonic_word);
    }

    Ok(SeedWords::new(mnemonic_sequence))
}

/// Generates a vector of bytes that represent the provided mnemonic sequence of words, the language of the mnemonic
/// sequence is detected
pub fn to_bytes(mnemonic_seq: &SeedWords) -> Result<Hidden<Vec<u8>>, MnemonicError> {
    let language = MnemonicLanguage::detect_language(mnemonic_seq)?;
    to_bytes_with_language(mnemonic_seq, &language)
}

/// Generates a vector of bytes that represent the provided mnemonic sequence of words using the specified language
/// Each of the input string map to a 11bit long word. So if we write the bit representation of the whole input, it will
/// look something like this:
/// .....CCCCCCCCCCCBBBBBBBBBBBAAAAAAAAAAA, the input represented as one very large number would look like
/// A+B*2^11+C*2^22+... And we want to cut it (from the right) to 8 bit long numbers like this:
/// .....eddddddddccccccccbbbbbbbbaaaaaaaa, the output represented as one very large number would look like
/// a+b*2^8+c*2^16+... Where 'A' is the first mnemonic word in the seq and 'a' is the first byte output.
/// So the algo works like this:
/// We add 11bits number to what we have 'rest' shifted by the number of bit representation of rest ('rest_bits').
/// We now have enough bits to get some output, we take 8 bits and produce output byte. We do this as long as we have at
/// least 8 bits in the 'rest'.
/// Sample of couple first steps:
/// 1) the first output 'a' is last 8 bits from input 'A', we have leftover 3 bits from 'A'
/// 2) We add 5 bits from 'B' to generate 'b', the leftover is 6 bits from 'B'
/// 3) We add 2 bits from 'C to generate 'c', now we have 8 bits needed to generate 'd' and we have 1 bit leftover.
pub fn to_bytes_with_language(
    mnemonic_seq: &SeedWords,
    language: &MnemonicLanguage,
) -> Result<Hidden<Vec<u8>>, MnemonicError> {
    const MASK: u64 = (1u64 << 8) - 1;
    // Sized up front so the buffer never reallocates and leaves an unzeroized copy behind
    let mut bytes = Hidden::hide(Vec::with_capacity(mnemonic_seq.len().saturating_mul(11).div_ceil(8)));
    let mut rest = 0u64;
    let mut rest_bits: u8 = 0;

    for curr_ind in 0..mnemonic_seq.len() {
        let index = find_mnemonic_index_from_word(
            mnemonic_seq
                .get_word(curr_ind)
                .map_err(|_| MnemonicError::IndexOutOfBounds)?,
            *language,
        )
        .ok_or(MnemonicError::WordNotFound {
            position: curr_ind.saturating_add(1),
        })? as u64;
        // Add 11 bits to the front
        rest = rest.saturating_add(index << rest_bits);
        rest_bits = rest_bits.saturating_add(11);
        while rest_bits >= 8 {
            // Get last 8 bits and shift it
            bytes.reveal_mut().push((rest & MASK) as u8);
            rest >>= 8;
            rest_bits = rest_bits.saturating_sub(8);
        }
    }
    // If we have any leftover, we write it.
    if rest > 0 {
        bytes.reveal_mut().push((rest & MASK) as u8);
    }
    Ok(bytes)
}

pub trait Mnemonic<T> {
    fn from_mnemonic(mnemonic_seq: &SeedWords, passphrase: Option<SafePassword>) -> Result<T, CipherError>;
    fn from_mnemonic_with_language(
        mnemonic_seq: &SeedWords,
        language: MnemonicLanguage,
        passphrase: Option<SafePassword>,
    ) -> Result<T, CipherError>;
    fn to_mnemonic(
        &self,
        language: MnemonicLanguage,
        passphrase: Option<SafePassword>,
    ) -> Result<SeedWords, CipherError>;
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use std::str::FromStr;

    use tari_crypto::{keys::SecretKey, ristretto::RistrettoSecretKey, tari_utilities::byte_array::ByteArray};

    use super::*;
    use crate::seeds::mnemonic;

    #[test]
    fn test_check_wordlists_sorted() {
        for i in 0..2047 {
            if (MNEMONIC_CHINESE_SIMPLIFIED_WORDS[i] > MNEMONIC_CHINESE_SIMPLIFIED_WORDS[i + 1]) ||
                (MNEMONIC_ENGLISH_WORDS[i] > MNEMONIC_ENGLISH_WORDS[i + 1]) ||
                (MNEMONIC_FRENCH_WORDS[i] > MNEMONIC_FRENCH_WORDS[i + 1]) ||
                (MNEMONIC_ITALIAN_WORDS[i] > MNEMONIC_ITALIAN_WORDS[i + 1]) ||
                (MNEMONIC_JAPANESE_WORDS[i] > MNEMONIC_JAPANESE_WORDS[i + 1]) ||
                (MNEMONIC_KOREAN_WORDS[i] > MNEMONIC_KOREAN_WORDS[i + 1]) ||
                (MNEMONIC_SPANISH_WORDS[i] > MNEMONIC_SPANISH_WORDS[i + 1])
            {
                panic!();
            }
        }
    }

    #[test]
    fn test_string_to_enum_conversion() {
        let my_enum = MnemonicLanguage::from_str("ChineseSimplified").unwrap();
        assert_eq!(my_enum, MnemonicLanguage::ChineseSimplified);
        let my_enum = MnemonicLanguage::from_str("English").unwrap();
        assert_eq!(my_enum, MnemonicLanguage::English);
        let my_enum = MnemonicLanguage::from_str("French").unwrap();
        assert_eq!(my_enum, MnemonicLanguage::French);
        let my_enum = MnemonicLanguage::from_str("Italian").unwrap();
        assert_eq!(my_enum, MnemonicLanguage::Italian);
        let my_enum = MnemonicLanguage::from_str("Japanese").unwrap();
        assert_eq!(my_enum, MnemonicLanguage::Japanese);
        let my_enum = MnemonicLanguage::from_str("Korean").unwrap();
        assert_eq!(my_enum, MnemonicLanguage::Korean);
        let my_enum = MnemonicLanguage::from_str("Spanish").unwrap();
        assert_eq!(my_enum, MnemonicLanguage::Spanish);
        let my_language = "TariVerse";
        match MnemonicLanguage::from_str(my_language) {
            Ok(_) => panic!("Language '{my_language}' is not a member of 'MnemonicLanguage'!"),
            Err(e) => assert_eq!(e, strum::ParseError::VariantNotFound),
        }
    }

    #[test]
    fn test_language_detection() {
        // Test valid Mnemonic words
        let language = MnemonicLanguage::from("目").expect("");
        assert_eq!(language, MnemonicLanguage::ChineseSimplified);
        let language = MnemonicLanguage::from("trick").expect("");
        assert_eq!(language, MnemonicLanguage::English);
        let language = MnemonicLanguage::from("risque").expect("");
        assert_eq!(language, MnemonicLanguage::French);
        let language = MnemonicLanguage::from("topazio").expect("");
        assert_eq!(language, MnemonicLanguage::Italian);
        let language = MnemonicLanguage::from("ふりる").expect("");
        assert_eq!(language, MnemonicLanguage::Japanese);
        let language = MnemonicLanguage::from("마지막").expect("");
        assert_eq!(language, MnemonicLanguage::Korean);
        let language = MnemonicLanguage::from("sala").expect("");
        assert_eq!(language, MnemonicLanguage::Spanish);

        // Test Invalid Mnemonic words
        assert!(MnemonicLanguage::from("馕").is_err()); // Invalid Mnemonic Chinese Simplified word
        assert!(MnemonicLanguage::from("retro").is_err()); // Invalid Mnemonic English word
        assert!(MnemonicLanguage::from("flâner").is_err()); // Invalid Mnemonic French word
        assert!(MnemonicLanguage::from("meriggiare").is_err()); // Invalid Mnemonic Italian word
        assert!(MnemonicLanguage::from("おかあさん").is_err()); // Invalid Mnemonic Japanese word
        assert!(MnemonicLanguage::from("답정너").is_err()); // Invalid Mnemonic Korean word
        assert!(MnemonicLanguage::from("desvelado").is_err()); // Invalid Mnemonic Spanish word

        // English/Spanish + English/French -> English
        let words1 = SeedWords::new(vec![
            Hidden::hide("album".to_string()),
            Hidden::hide("area".to_string()),
            Hidden::hide("opera".to_string()),
            Hidden::hide("abandon".to_string()),
        ]);
        assert_eq!(
            MnemonicLanguage::detect_language(&words1),
            Ok(MnemonicLanguage::English)
        );

        // English/Spanish + English/French + Italian/Spanish
        let words2 = SeedWords::new(vec![
            Hidden::hide("album".to_string()),
            Hidden::hide("area".to_string()),
            Hidden::hide("opera".to_string()),
            Hidden::hide("abandon".to_string()),
            Hidden::hide("tipico".to_string()),
        ]);
        assert!(MnemonicLanguage::detect_language(&words2).is_err());

        // bounds check (last word is invalid)
        let words3 = SeedWords::new(vec![
            Hidden::hide("album".to_string()),
            Hidden::hide("area".to_string()),
            Hidden::hide("opera".to_string()),
            Hidden::hide("abandon".to_string()),
            Hidden::hide("topazio".to_string()),
        ]);
        assert!(MnemonicLanguage::detect_language(&words3).is_err());

        // building up a word list: English/French + French -> French
        let mut words = Vec::with_capacity(3);
        words.push(Hidden::hide("concert".to_string()));
        assert_eq!(
            MnemonicLanguage::detect_language(&SeedWords::new(words.clone())),
            Ok(MnemonicLanguage::English)
        );
        words.push(Hidden::hide("abandon".to_string()));
        assert_eq!(
            MnemonicLanguage::detect_language(&SeedWords::new(words.clone())),
            Ok(MnemonicLanguage::English)
        );
        words.push(Hidden::hide("barbier".to_string()));
        assert_eq!(
            MnemonicLanguage::detect_language(&SeedWords::new(words)),
            Ok(MnemonicLanguage::French)
        );
    }

    #[test]
    fn test_find_index_from_word_or_word_from_index() {
        // Encoding and Decoding using Chinese Simplified
        let desired_index = 45;
        let desired_word = MNEMONIC_CHINESE_SIMPLIFIED_WORDS[desired_index].to_string();
        let index = find_mnemonic_index_from_word(&desired_word, MnemonicLanguage::ChineseSimplified).expect("");
        assert_eq!(desired_index, index);
        let word = find_mnemonic_word_from_index(desired_index, MnemonicLanguage::ChineseSimplified).expect("");
        assert_eq!(&desired_word, word.reveal());

        // Encoding and Decoding using English Simplified
        let desired_index = 1717;
        let desired_word = MNEMONIC_ENGLISH_WORDS[desired_index].to_string();
        let index = find_mnemonic_index_from_word(&desired_word, MnemonicLanguage::English).expect("");
        assert_eq!(desired_index, index);
        let word = find_mnemonic_word_from_index(desired_index, MnemonicLanguage::English).expect("");
        assert_eq!(&desired_word, word.reveal());

        // Encoding and Decoding using French Simplified
        let desired_index = 824;
        let desired_word = MNEMONIC_FRENCH_WORDS[desired_index].to_string();
        let index = find_mnemonic_index_from_word(&desired_word, MnemonicLanguage::French).expect("");
        assert_eq!(desired_index, index);
        let word = find_mnemonic_word_from_index(desired_index, MnemonicLanguage::French).expect("");
        assert_eq!(&desired_word, word.reveal());

        // Encoding and Decoding using Italian Simplified
        let desired_index = 1123;
        let desired_word = MNEMONIC_ITALIAN_WORDS[desired_index].to_string();
        let index = find_mnemonic_index_from_word(&desired_word, MnemonicLanguage::Italian).expect("");
        assert_eq!(desired_index, index);
        let word = find_mnemonic_word_from_index(desired_index, MnemonicLanguage::Italian).expect("");
        assert_eq!(&desired_word, word.reveal());

        // Encoding and Decoding using Japanese Simplified
        let desired_index = 1856;
        let desired_word = MNEMONIC_JAPANESE_WORDS[desired_index].to_string();
        let index = find_mnemonic_index_from_word(&desired_word, MnemonicLanguage::Japanese).expect("");
        assert_eq!(desired_index, index);
        let word = find_mnemonic_word_from_index(desired_index, MnemonicLanguage::Japanese).expect("");
        assert_eq!(&desired_word, word.reveal());

        // Encoding and Decoding using Korean Simplified
        let desired_index = 345;
        let desired_word = MNEMONIC_KOREAN_WORDS[desired_index].to_string();
        let index = find_mnemonic_index_from_word(&desired_word, MnemonicLanguage::Korean).expect("");
        assert_eq!(desired_index, index);
        let word = find_mnemonic_word_from_index(desired_index, MnemonicLanguage::Korean).expect("");
        assert_eq!(&desired_word, word.reveal());

        // Encoding and Decoding using Spanish Simplified
        let desired_index = 345;
        let desired_word = MNEMONIC_SPANISH_WORDS[desired_index].to_string();
        let index = find_mnemonic_index_from_word(&desired_word, MnemonicLanguage::Spanish).expect("");
        assert_eq!(desired_index, index);
        let word = find_mnemonic_word_from_index(desired_index, MnemonicLanguage::Spanish).expect("");
        assert_eq!(&desired_word, word.reveal());
    }

    #[test]
    fn test_mnemonic_from_bytes_and_to_bytes() {
        let secretkey_bytes = RistrettoSecretKey::random(&mut rand::rng()).to_vec();
        let mnemonic_seq = mnemonic::from_bytes(&secretkey_bytes, MnemonicLanguage::English).expect("");
        let mnemonic_bytes = mnemonic::to_bytes(&mnemonic_seq).expect("");
        let mismatched_bytes = secretkey_bytes
            .iter()
            .zip(mnemonic_bytes.reveal().iter())
            .filter(|&(a, b)| a != b)
            .count();
        assert_eq!(mismatched_bytes, 0);
    }

    #[test]
    fn fuzzer() {
        use rand::Rng;
        let start = 33;
        // We need the step by eleven to make sure that from_bytes will not do a padding with zeros.
        for len in (start..1024).step_by(11) {
            let mut secretkey_bytes = vec![0u8; len];
            rand::rng().fill_bytes(&mut secretkey_bytes);
            let mnemonic_seq = mnemonic::from_bytes(&secretkey_bytes, MnemonicLanguage::English).unwrap();
            let mnemonic_bytes = mnemonic::to_bytes(&mnemonic_seq).unwrap();
            assert_eq!(&secretkey_bytes, mnemonic_bytes.reveal(), "failed len = {len}");
        }
    }

    #[test]
    fn nfc_words_resolve_to_the_stored_word_index() {
        for (language, list) in [
            (MnemonicLanguage::Japanese, &MNEMONIC_JAPANESE_WORDS),
            (MnemonicLanguage::Korean, &MNEMONIC_KOREAN_WORDS),
        ] {
            for (index, word) in list.iter().enumerate() {
                let composed = word.nfc().collect::<String>();
                assert_eq!(find_mnemonic_index_from_word(word, language), Some(index));
                assert_eq!(find_mnemonic_index_from_word(&composed, language), Some(index));
            }
        }
    }

    #[test]
    fn full_width_latin_resolves_for_english() {
        assert_eq!(
            find_mnemonic_index_from_word("ａｂａｎｄｏｎ", MnemonicLanguage::English),
            Some(0)
        );
        assert_eq!(
            find_mnemonic_index_from_word("ＡＢＡＮＤＯＮ", MnemonicLanguage::English),
            Some(0)
        );
        // The "ﬁ" ligature is only folded to "fi" by NFKD
        assert_eq!(
            find_mnemonic_index_from_word("\u{FB01}le", MnemonicLanguage::English),
            Some(MNEMONIC_ENGLISH_WORDS.binary_search(&"file").unwrap())
        );
    }

    #[test]
    fn surrounding_unicode_whitespace_is_ignored() {
        assert_eq!(
            find_mnemonic_index_from_word("abandon\u{00A0}", MnemonicLanguage::English),
            Some(0)
        );
        assert_eq!(
            find_mnemonic_index_from_word("\u{00A0}abandon", MnemonicLanguage::English),
            Some(0)
        );
        for (language, list) in [
            (MnemonicLanguage::Japanese, &MNEMONIC_JAPANESE_WORDS),
            (MnemonicLanguage::Korean, &MNEMONIC_KOREAN_WORDS),
        ] {
            let padded = format!("{}\u{00A0}", list[0].nfc().collect::<String>());
            assert_eq!(find_mnemonic_index_from_word(&padded, language), Some(0));
        }
    }

    #[test]
    fn spacing_accents_are_ignored() {
        assert_eq!(
            find_mnemonic_index_from_word("abandon\u{00B4}", MnemonicLanguage::English),
            Some(0)
        );
        assert_eq!(
            find_mnemonic_index_from_word("acade\u{00B4}mie", MnemonicLanguage::French),
            Some(MNEMONIC_FRENCH_WORDS.binary_search(&"academie").unwrap())
        );
    }

    #[test]
    fn over_long_words_are_rejected() {
        // Full-width forms take 3 bytes per ASCII letter, and NFC is never longer than the stored NFD form
        for list in [
            &MNEMONIC_CHINESE_SIMPLIFIED_WORDS,
            &MNEMONIC_ENGLISH_WORDS,
            &MNEMONIC_FRENCH_WORDS,
            &MNEMONIC_ITALIAN_WORDS,
            &MNEMONIC_JAPANESE_WORDS,
            &MNEMONIC_KOREAN_WORDS,
            &MNEMONIC_SPANISH_WORDS,
        ] {
            assert!(list.iter().all(|w| w.len() * 3 <= MAX_MNEMONIC_WORD_BYTES));
        }
        // Combining marks are stripped for English, so only the cap rejects the longer of these
        let at_limit = format!("abandon{}", "\u{0301}".repeat(60));
        let over_limit = format!("abandon{}", "\u{0301}".repeat(61));
        assert_eq!(at_limit.len(), 127);
        assert_eq!(over_limit.len(), 129);
        assert_eq!(
            find_mnemonic_index_from_word(&at_limit, MnemonicLanguage::English),
            Some(0)
        );
        assert_eq!(
            find_mnemonic_index_from_word(&over_limit, MnemonicLanguage::English),
            None
        );
    }

    #[test]
    fn nfc_seed_restores_the_same_cipher_seed() {
        use crate::seeds::cipher_seed::CipherSeed;

        for language in [MnemonicLanguage::Japanese, MnemonicLanguage::Korean] {
            // Most Japanese words are unaffected by NFC, so draw seeds until one contains a word that is
            let (seed, stored, composed) = (0..100)
                .find_map(|_| {
                    let seed = CipherSeed::random();
                    let stored = seed.to_mnemonic(language, None).unwrap();
                    let composed = SeedWords::new(
                        (0..stored.len())
                            .map(|i| Hidden::hide(stored.get_word(i).unwrap().nfc().collect::<String>()))
                            .collect(),
                    );
                    (stored != composed).then_some((seed, stored, composed))
                })
                .unwrap_or_else(|| panic!("no {language} seed with an NFC-sensitive word in 100 draws"));
            assert_eq!(CipherSeed::from_mnemonic(&stored, None).unwrap(), seed);
            assert_eq!(CipherSeed::from_mnemonic(&composed, None).unwrap(), seed);
            assert_eq!(
                CipherSeed::from_mnemonic_with_language(&composed, language, None).unwrap(),
                seed
            );
        }
    }

    #[test]
    fn an_unknown_word_is_reported_by_position_not_by_value() {
        let mut words = vec!["abandon"; 24];
        words[6] = "notaseedword";
        let seq = SeedWords::new(words.iter().map(|w| Hidden::hide((*w).to_string())).collect());
        let err = to_bytes_with_language(&seq, &MnemonicLanguage::English).unwrap_err();
        assert_eq!(err, MnemonicError::WordNotFound { position: 7 });
        assert!(!err.to_string().contains("notaseedword"));
        assert!(err.to_string().contains('7'));
    }
}
