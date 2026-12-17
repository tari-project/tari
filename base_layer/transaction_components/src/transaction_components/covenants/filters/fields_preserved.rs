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

use crate::transaction_components::covenants::{
    context::CovenantContext,
    error::CovenantError,
    filters::Filter,
    output_set::OutputSet,
    work::byte_work,
};

/// Holding struct for the "output fields preserved" filter
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldsPreservedFilter;

impl Filter for FieldsPreservedFilter {
    // Filters out all outputs that do not duplicate the specified input field in the covenant context for each output
    // in the set.
    fn filter(&self, context: &mut CovenantContext<'_>, output_set: &mut OutputSet<'_>) -> Result<(), CovenantError> {
        let fields = context.next_arg()?.require_outputfields()?;
        // Nothing to compare, and measuring the input fields would be work that is not charged
        if output_set.is_empty() {
            return Ok(());
        }
        // Equality stops at the first difference, so the output side compares at most as many bytes as the input side
        let per_output = fields
            .iter()
            .map(|field| byte_work(field.input_field_value_len(context.input()).saturating_mul(2)))
            .fold(0, u64::saturating_add)
            .max(1);
        context.charge((output_set.len() as u64).saturating_mul(per_output))?;
        let input = context.input();
        output_set.retain(|output| Ok(fields.iter().all(|field| field.is_eq_input(input, output))))?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use super::*;
    use crate::{
        covenant,
        key_manager::KeyManager,
        transaction_components::{
            OutputType,
            covenants::{
                Covenant,
                WorkMeter,
                filters::test::setup_filter_test,
                test::{create_input, create_outputs, script_encoded_512},
            },
        },
    };

    #[test]
    fn it_filters_outputs_that_match_input_fields() {
        let covenant =
            covenant!(fields_preserved(@fields(@field::features_maturity, @field::features_output_type))).unwrap();
        let key_manager = KeyManager::new_random().unwrap();
        let mut input = create_input(&key_manager);
        input.set_maturity(42).unwrap();
        input.features_mut().unwrap().output_type = OutputType::ValidatorNodeRegistration;
        let (mut context, outputs) = setup_filter_test(
            &covenant,
            &input,
            0,
            |outputs| {
                outputs[5].features.maturity = 42;
                outputs[5].features.output_type = OutputType::ValidatorNodeRegistration;
                outputs[7].features.maturity = 42;
                outputs[7].features.output_type = OutputType::ValidatorNodeRegistration;
                outputs[8].features.maturity = 42;
                outputs[8].features.output_type = OutputType::Coinbase;
            },
            &key_manager,
        );
        let mut output_set = OutputSet::new(&outputs);

        FieldsPreservedFilter.filter(&mut context, &mut output_set).unwrap();

        assert_eq!(output_set.get_selected_indexes(), vec![5, 7]);
        assert_eq!(output_set.len(), 2);
    }

    #[test]
    fn it_charges_one_unit_per_64_bytes_compared() {
        let key_manager = KeyManager::new_random().unwrap();
        let mut input = create_input(&key_manager);
        input.set_script(script_encoded_512()).unwrap();
        let outputs = create_outputs(10, Default::default(), &key_manager);
        let work_charged = |covenant: Covenant| {
            let mut context = CovenantContext::with_limits(
                covenant.tokens().unwrap().into(),
                &input,
                0,
                WorkMeter::unlimited(),
                None,
            );
            context.next_filter().unwrap();
            FieldsPreservedFilter
                .filter(&mut context, &mut OutputSet::new(&outputs))
                .unwrap();
            u64::MAX.saturating_sub(context.into_meter().remaining())
        };
        assert_eq!(
            work_charged(covenant!(fields_preserved(@fields(@field::features_maturity))).unwrap()),
            10
        );
        // Both sides of each comparison count: 2 * 512 bytes
        assert_eq!(
            work_charged(covenant!(fields_preserved(@fields(@field::script))).unwrap()),
            10 * 16
        );
    }

    #[test]
    fn it_charges_nothing_for_an_empty_set() {
        let key_manager = KeyManager::new_random().unwrap();
        let mut input = create_input(&key_manager);
        input.set_script(script_encoded_512()).unwrap();
        let covenant = covenant!(fields_preserved(@fields(@field::script, @field::script))).unwrap();
        let mut context =
            CovenantContext::with_limits(covenant.tokens().unwrap().into(), &input, 0, WorkMeter::new(0), None);
        context.next_filter().unwrap();
        let outputs = create_outputs(1, Default::default(), &key_manager);
        let mut output_set = OutputSet::new(&outputs);
        output_set.clear();
        FieldsPreservedFilter.filter(&mut context, &mut output_set).unwrap();
        assert!(!context.has_more_tokens());
    }
}
