//  Copyright 2021, The Tari Project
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

use digest::Digest;

use crate::transaction_components::covenants::{
    context::CovenantContext,
    error::CovenantError,
    filters::Filter,
    output_set::OutputSet,
};

/// Holding struct for the "output fields that hash to a given hash" filter
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldsHashedEqFilter;

impl Filter for FieldsHashedEqFilter {
    // Filters out all outputs that do not have the hashed output field equal to the specified hash value
    // based on the next two arguments in the covenant context.
    fn filter(&self, context: &mut CovenantContext<'_>, output_set: &mut OutputSet<'_>) -> Result<(), CovenantError> {
        let fields = context.next_arg()?.require_outputfields()?;
        let hash = context.next_arg()?.require_hash()?;
        output_set.retain(|output| {
            let challenge = fields.construct_challenge_from(output, context)?.finalize();
            Ok(challenge[..] == *hash)
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use blake2::Blake2b;
    use digest::{Update, consts::U32};
    use tari_common_types::types::FixedHash;
    use tari_crypto::hashing::DomainSeparation;

    use super::*;
    use crate::{
        covenant,
        key_manager::KeyManager,
        transaction_components::{
            OutputFeatures,
            TransactionOutput,
            covenants::{
                BaseLayerCovenantsDomain,
                COVENANTS_FIELD_HASHER_LABEL,
                Covenant,
                WorkMeter,
                filters::test::setup_filter_test,
                test::{
                    covenant_encoded_4096,
                    create_input,
                    create_outputs,
                    make_sample_sidechain_feature,
                    script_encoded_512,
                },
            },
        },
    };
    #[test]
    fn it_filters_outputs_with_fields_that_hash_to_given_hash() {
        let key_manager = KeyManager::new_random().unwrap();
        let features = OutputFeatures {
            maturity: 42,
            sidechain_feature: Some(make_sample_sidechain_feature()),
            ..Default::default()
        };
        let mut hasher = Blake2b::<U32>::new();
        BaseLayerCovenantsDomain::add_domain_separation_tag(&mut hasher, COVENANTS_FIELD_HASHER_LABEL);
        let hash = hasher.chain(borsh::to_vec(&features).unwrap()).finalize();
        let covenant = covenant!(fields_hashed_eq(@fields(@field::features), @hash(hash.into()))).unwrap();
        let input = create_input(&key_manager);
        let (mut context, outputs) = setup_filter_test(
            &covenant,
            &input,
            0,
            |outputs| {
                outputs[5].features = features.clone();
                outputs[6].features = OutputFeatures {
                    maturity: 41,
                    sidechain_feature: Some(make_sample_sidechain_feature()),
                    ..Default::default()
                };
                outputs[7].features = features;
            },
            &key_manager,
        );
        let mut output_set = OutputSet::new(&outputs);
        FieldsHashedEqFilter.filter(&mut context, &mut output_set).unwrap();

        assert_eq!(output_set.len(), 2);
        assert_eq!(output_set.get_selected_indexes(), vec![5, 7]);
    }

    /// The work units `covenant`, a `fields_hashed_eq` filter, charges to filter `outputs`
    fn work_charged(covenant: &Covenant, outputs: &[TransactionOutput], key_manager: &KeyManager) -> u64 {
        let input = create_input(key_manager);
        let tokens = covenant.tokens().unwrap().into();
        let mut context = CovenantContext::with_limits(tokens, &input, 0, WorkMeter::unlimited(), None);
        context.next_filter().unwrap();
        FieldsHashedEqFilter
            .filter(&mut context, &mut OutputSet::new(outputs))
            .unwrap();
        u64::MAX.saturating_sub(context.into_meter().remaining())
    }

    #[test]
    fn it_charges_one_unit_per_64_bytes_of_each_field() {
        let key_manager = KeyManager::new_random().unwrap();
        let mut outputs = create_outputs(10, Default::default(), &key_manager);
        let hash = FixedHash::zero();

        // A small field costs one unit per output
        let maturity = covenant!(fields_hashed_eq(@fields(@field::features_maturity), @hash(hash))).unwrap();
        assert_eq!(work_charged(&maturity, &outputs, &key_manager), 10);

        for output in &mut outputs {
            output.script = script_encoded_512();
            output.covenant = covenant_encoded_4096();
        }
        let script = covenant!(fields_hashed_eq(@fields(@field::script), @hash(hash))).unwrap();
        assert_eq!(work_charged(&script, &outputs, &key_manager), 10 * 8);
        let covenant = covenant!(fields_hashed_eq(@fields(@field::covenant), @hash(hash))).unwrap();
        assert_eq!(work_charged(&covenant, &outputs, &key_manager), 10 * 64);
        let both = covenant!(fields_hashed_eq(@fields(@field::script, @field::covenant, @field::features_maturity), @hash(hash))).unwrap();
        assert_eq!(work_charged(&both, &outputs, &key_manager), 10 * (8 + 64 + 1));
    }

    #[test]
    fn it_fails_with_the_work_limit_error_past_the_limit() {
        let key_manager = KeyManager::new_random().unwrap();
        let mut outputs = create_outputs(10, Default::default(), &key_manager);
        for output in &mut outputs {
            output.script = script_encoded_512();
        }
        let covenant = covenant!(fields_hashed_eq(@fields(@field::script), @hash(FixedHash::zero()))).unwrap();
        let input = create_input(&key_manager);
        let run = |limit| {
            let mut context = CovenantContext::with_limits(
                covenant.tokens().unwrap().into(),
                &input,
                0,
                WorkMeter::new(limit),
                None,
            );
            context.next_filter().unwrap();
            FieldsHashedEqFilter.filter(&mut context, &mut OutputSet::new(&outputs))
        };
        run(80).unwrap();
        assert!(matches!(run(79), Err(CovenantError::WorkLimitExceeded)));
    }
}
