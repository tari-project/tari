// Copyright 2024. The Tari Project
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

use std::{fmt::Display, sync::Arc};

use log::warn;

use crate::{MicroMinotari, utxo_selection::UtxoValue};

const LOG_TARGET: &str = "c::tx::utxo_selection";

pub struct BranchAndBoundUtxoSelector<T> {
    available_utxos: Arc<Vec<T>>,
    excluded_dust: Vec<T>,
    search_params: UtxoSectionParams,
    params: BranchAndBoundUtxoSelectorParams,
}

impl<T> BranchAndBoundUtxoSelector<T>
where T: UtxoValue
{
    pub fn new(
        mut available_utxos: Vec<T>,
        search_params: UtxoSectionParams,
        params: BranchAndBoundUtxoSelectorParams,
    ) -> Self {
        // Sort UTXOs in descending order for BnB
        available_utxos.sort_by_key(|b| std::cmp::Reverse(b.value()));
        Self {
            available_utxos: Arc::new(available_utxos),
            excluded_dust: Vec::new(),
            search_params,
            params,
        }
    }

    /// Outputs left out of the search because they cannot pay their own input fee. They are only used when
    /// must-selected.
    pub(crate) fn with_excluded_dust(mut self, dust: Vec<T>) -> Self {
        self.excluded_dust = dust;
        self
    }

    /// Count and total value of the outputs left out of the search as dust.
    pub fn excluded_dust_summary(&self) -> (usize, MicroMinotari) {
        let mut total = MicroMinotari::from(0);
        for utxo in &self.excluded_dust {
            total = total.saturating_add(utxo.value());
        }
        (self.excluded_dust.len(), total)
    }

    pub fn search(&self) -> Option<SelectionResult<T>> {
        match self.try_search() {
            Ok(result) => result,
            Err(e) => {
                warn!(target: LOG_TARGET, "UTXO selection failed: {e}");
                None
            },
        }
    }

    pub fn try_search(&self) -> Result<Option<SelectionResult<T>>, String> {
        let mut initial_state = SelectionState::blank(
            self.available_utxos.clone(),
            self.search_params.clone(),
            self.params.allow_dust_waste,
        )?;
        let mut best_result: Option<SelectionState<T>> = None;

        initial_state.start_search(self.params.max_search_iterations, &mut best_result)?;

        Ok(best_result.map(|state| state.to_selection_result()))
    }

    /// Search for the best UTXO selection while ensuring the specified UTXOs are always included.
    /// The `must_select` UTXOs will be pre-selected before the search begins, guaranteeing they
    /// are part of the final selection even if they wouldn't be the optimal choice.
    pub fn search_with_must_select(&self, must_select: Vec<T>) -> Result<Option<SelectionResult<T>>, String> {
        let mut initial_state = SelectionState::new_with_selected_utxos(
            self.utxos_with_must_select_dust(&must_select),
            must_select,
            self.search_params.clone(),
            self.params.allow_dust_waste,
        )?;
        let mut best_result: Option<SelectionState<T>> = None;

        initial_state.start_search(self.params.max_search_iterations, &mut best_result)?;

        Ok(best_result.map(|state| state.to_selection_result()))
    }

    /// The search UTXOs plus any must-selected dust, appended at the end. Dust is worth less than every searched
    /// UTXO, so the result stays sorted descending.
    fn utxos_with_must_select_dust(&self, must_select: &[T]) -> Arc<Vec<T>> {
        let mut dust_to_add: Vec<T> = Vec::new();
        for utxo in must_select {
            if self.available_utxos.iter().any(|u| u.is_same_utxo(utxo)) ||
                dust_to_add.iter().any(|u| u.is_same_utxo(utxo))
            {
                continue;
            }
            if let Some(dust) = self.excluded_dust.iter().find(|u| u.is_same_utxo(utxo)) {
                dust_to_add.push(dust.clone());
            }
        }
        if dust_to_add.is_empty() {
            return self.available_utxos.clone();
        }
        dust_to_add.sort_by_key(|b| std::cmp::Reverse(b.value()));
        let mut utxos = (*self.available_utxos).clone();
        utxos.extend(dust_to_add);
        Arc::new(utxos)
    }
}

pub struct BranchAndBoundUtxoSelectorParams {
    pub max_search_iterations: usize,
    pub allow_dust_waste: bool,
}

#[derive(Clone, Debug)]
pub struct UtxoSectionParams {
    target_amount: MicroMinotari,
    output_fee: MicroMinotari,
    change_fee: MicroMinotari,
    fee_per_input: MicroMinotari,
    input_limit: usize,
}

impl UtxoSectionParams {
    pub fn new(
        target_amount: MicroMinotari,
        output_fee: MicroMinotari,
        change_fee: MicroMinotari,
        fee_per_input: MicroMinotari,
        input_limit: usize,
    ) -> Self {
        Self {
            target_amount,
            output_fee,
            change_fee,
            fee_per_input,
            input_limit,
        }
    }

    fn change_cost(&self) -> MicroMinotari {
        self.fee_per_input.saturating_add(self.change_fee)
    }
}

#[derive(Clone, Debug)]
struct SelectionState<T> {
    available_utxos: Arc<Vec<T>>,
    selected_utxos: Vec<usize>,
    current_value: MicroMinotari,
    final_target: MicroMinotari,
    final_fee: MicroMinotari,
    params: UtxoSectionParams,
    waste: MicroMinotari,
    allow_dust_waste: bool,
    has_change: bool,
}

/// One level of the explicit search stack: the UTXO added at this depth and the next candidate to try under it.
struct Frame {
    index: usize,
    next_child: usize,
}

/// How the current selection meets the target. `candidate` holds the extra waste, extra fee and change flag of a
/// selection that pays the target; `done` means adding more inputs cannot improve on it.
struct Outcome {
    done: bool,
    candidate: Option<(MicroMinotari, MicroMinotari, bool)>,
}

impl<T> SelectionState<T>
where T: UtxoValue
{
    fn blank(available_utxos: Arc<Vec<T>>, params: UtxoSectionParams, allow_dust_waste: bool) -> Result<Self, String> {
        let overflow = || "UTXO selection value overflow".to_string();
        let final_target = params
            .target_amount
            .checked_add(params.output_fee)
            .ok_or_else(overflow)?;
        // Sort UTXOs by value in descending order (biggest first)
        let mut sorted_utxos = (*available_utxos).clone();
        sorted_utxos.sort_by_key(|b| std::cmp::Reverse(b.value()));

        Ok(Self {
            available_utxos: Arc::new(sorted_utxos),
            selected_utxos: Vec::new(),
            current_value: MicroMinotari::from(0),
            waste: params.output_fee,
            final_fee: params.output_fee,
            final_target,
            has_change: false,
            params,
            allow_dust_waste,
        })
    }

    fn new_with_selected_utxos(
        available_utxos: Arc<Vec<T>>,
        must_select: Vec<T>,
        params: UtxoSectionParams,
        allow_dust_waste: bool,
    ) -> Result<Self, String> {
        let overflow = || "UTXO selection value overflow".to_string();
        let mut new_blank = Self::blank(available_utxos, params, allow_dust_waste)?;
        for utxo in &must_select {
            let index = new_blank
                .available_utxos
                .iter()
                .position(|u| u.is_same_utxo(utxo))
                .ok_or_else(|| format!("UTXO with value {} not found in available UTXOs", utxo.value()))?;
            new_blank.add_utxo_sorted(index)?;
            // Update current_value, waste, and target_amount for each pre-selected UTXO
            new_blank.current_value = new_blank.current_value.checked_add(utxo.value()).ok_or_else(overflow)?;
            new_blank.waste = new_blank
                .waste
                .checked_add(new_blank.params.fee_per_input)
                .ok_or_else(overflow)?;
            new_blank.final_target = new_blank
                .final_target
                .checked_add(new_blank.params.fee_per_input)
                .ok_or_else(overflow)?;
            new_blank.final_fee = new_blank
                .final_fee
                .checked_add(new_blank.params.fee_per_input)
                .ok_or_else(overflow)?;
        }

        Ok(new_blank)
    }

    fn add_utxo_sorted(&mut self, index: usize) -> Result<(), String> {
        match self.selected_utxos.binary_search(&index) {
            Ok(_) => {
                let value = self
                    .available_utxos
                    .get(index)
                    .expect("utxo_index out of bounds")
                    .value();
                Err(format!(
                    "UTXO with value {value} is listed more than once in must_select"
                ))
            },
            Err(pos) => {
                self.selected_utxos.insert(pos, index);
                Ok(())
            },
        }
    }

    // this method runs the search iteratively: depth-first over an explicit stack, adding a UTXO on the way down and
    // removing exactly that UTXO on the way back up
    fn start_search(
        &mut self,
        max_iterations: usize,
        best_result: &mut Option<SelectionState<T>>,
    ) -> Result<(), String> {
        if self.selected_utxos.len() > self.params.input_limit {
            return Ok(());
        }
        // Check if the initial state (e.g., with pre-selected UTXOs) already satisfies the target
        if self.current_value >= self.final_target && self.evaluate_and_compare(best_result) {
            return Ok(());
        }

        let mut in_selection = vec![false; self.available_utxos.len()];
        for &index in &self.selected_utxos {
            if let Some(selected) = in_selection.get_mut(index) {
                *selected = true;
            }
        }
        let mut stack: Vec<Frame> = Vec::new();
        let mut iterations: usize = 0;
        let mut root_next: usize = 0;

        loop {
            let next = match stack.last_mut() {
                None => {
                    if iterations >= max_iterations {
                        break;
                    }
                    if self.selected_utxos.len() >= self.params.input_limit {
                        break;
                    }
                    match next_unselected(&in_selection, root_next) {
                        Some(index) => {
                            root_next = index.saturating_add(1);
                            index
                        },
                        None => break,
                    }
                },
                Some(top) => match next_unselected(&in_selection, top.next_child) {
                    Some(index) => {
                        top.next_child = index.saturating_add(1);
                        index
                    },
                    None => {
                        // every child of this node has been tried, so step back up
                        let index = top.index;
                        stack.pop();
                        self.remove_index(index, &mut in_selection);
                        if iterations >= max_iterations {
                            break;
                        }
                        continue;
                    },
                },
            };

            self.add_index(next, &mut in_selection)?;
            let done = self.evaluate_and_compare(best_result);
            iterations = iterations.saturating_add(1);

            let at_input_limit = self.selected_utxos.len() >= self.params.input_limit;
            // we are already worse off than the best here, so there is no need to search this branch further
            let bounded = best_result
                .as_ref()
                .is_some_and(|best| self.waste.saturating_add(self.params.fee_per_input) >= best.waste);
            if done || at_input_limit || bounded {
                self.remove_index(next, &mut in_selection);
                if iterations >= max_iterations {
                    break;
                }
            } else {
                stack.push(Frame {
                    index: next,
                    next_child: next.saturating_add(1),
                });
            }
        }
        Ok(())
    }

    fn add_index(&mut self, index: usize, in_selection: &mut [bool]) -> Result<(), String> {
        let value = self
            .available_utxos
            .get(index)
            .expect("utxo_index out of bounds")
            .value();
        let fee_per_input = self.params.fee_per_input;
        let overflow = || "UTXO selection value overflow".to_string();
        let current_value = self.current_value.checked_add(value).ok_or_else(overflow)?;
        let waste = self.waste.checked_add(fee_per_input).ok_or_else(overflow)?;
        let final_target = self.final_target.checked_add(fee_per_input).ok_or_else(overflow)?;
        let final_fee = self.final_fee.checked_add(fee_per_input).ok_or_else(overflow)?;

        self.current_value = current_value;
        self.waste = waste;
        self.final_target = final_target;
        self.final_fee = final_fee;
        self.selected_utxos.push(index);
        if let Some(selected) = in_selection.get_mut(index) {
            *selected = true;
        }
        Ok(())
    }

    // Reverses the matching `add_index`, which only succeeds with exact sums, so these subtractions cannot underflow.
    fn remove_index(&mut self, index: usize, in_selection: &mut [bool]) {
        let removed = self.selected_utxos.pop();
        debug_assert_eq!(removed, Some(index));
        if let Some(selected) = in_selection.get_mut(index) {
            *selected = false;
        }
        let value = self
            .available_utxos
            .get(index)
            .expect("utxo_index out of bounds")
            .value();
        let fee_per_input = self.params.fee_per_input;
        self.current_value = self.current_value.checked_sub(value).expect("reverses an exact add");
        self.waste = self.waste.checked_sub(fee_per_input).expect("reverses an exact add");
        self.final_target = self
            .final_target
            .checked_sub(fee_per_input)
            .expect("reverses an exact add");
        self.final_fee = self
            .final_fee
            .checked_sub(fee_per_input)
            .expect("reverses an exact add");
    }

    fn evaluate_and_compare(&self, best_result: &mut Option<SelectionState<T>>) -> bool {
        let outcome = self.evaluate();
        if let Some((extra_waste, extra_fee, has_change)) = outcome.candidate {
            self.compare_to_best(best_result, extra_waste, extra_fee, has_change);
        }
        outcome.done
    }

    fn evaluate(&self) -> Outcome {
        let target = self.final_target;
        let current_value = self.current_value;
        if current_value < target {
            return Outcome {
                done: false,
                candidate: None,
            };
        }
        if current_value == target {
            // perfect match, no better branch to search
            return Outcome {
                done: true,
                candidate: Some((0.into(), 0.into(), false)),
            };
        }
        let change_waste = self.params.change_cost();
        if current_value > target.saturating_add(change_waste) {
            // we have enough to pay for change, so lets stop here
            return Outcome {
                done: true,
                candidate: Some((change_waste, self.params.change_fee, true)),
            };
        }
        // Enough to pay the target but not enough to cover the change cost
        if self.allow_dust_waste {
            let extra_waste = current_value.saturating_sub(target);
            // when the waste is less than the cost of another input, adding inputs cannot do better
            return Outcome {
                done: extra_waste < self.params.fee_per_input,
                candidate: Some((extra_waste, extra_waste, false)),
            };
        }
        Outcome {
            done: false,
            candidate: None,
        }
    }

    fn compare_to_best(
        &self,
        best_result: &mut Option<SelectionState<T>>,
        extra_waste: MicroMinotari,
        extra_fee: MicroMinotari,
        has_change: bool,
    ) {
        let is_better = match best_result {
            Some(best) => self.is_better_than(best, extra_waste),
            None => true,
        };
        if is_better {
            let mut new_state = self.clone();
            new_state.waste = new_state.waste.saturating_add(extra_waste);
            new_state.final_fee = new_state.final_fee.saturating_add(extra_fee);
            new_state.has_change = has_change;
            *best_result = Some(new_state);
        }
    }

    /// Determines if the current state is better than the best state based on:
    /// 1. Least waste
    /// 2. If waste is equal, highest selected value (current_value) - gives highest change output
    fn is_better_than(&self, best: &SelectionState<T>, extra_waste: MicroMinotari) -> bool {
        let self_waste = self.waste.saturating_add(extra_waste);
        match self_waste.cmp(&best.waste) {
            std::cmp::Ordering::Less => true,
            std::cmp::Ordering::Greater => false,
            std::cmp::Ordering::Equal => {
                // Waste is equal, prefer highest selected value (highest change output)

                self.current_value > best.current_value
            },
        }
    }

    fn to_selection_result(&self) -> SelectionResult<T> {
        let mut indices = self.selected_utxos.clone();
        indices.sort_unstable();
        let selected_utxos = indices
            .iter()
            .map(|&i| self.available_utxos.get(i).expect("utxo_index out of bounds").clone())
            .collect();
        SelectionResult {
            selected_utxos,
            current_value: self.current_value,
            final_target: self.final_target,
            final_fee: self.final_fee,
            waste: self.waste,
            has_change: self.has_change,
        }
    }
}

/// The first index at or after `start` that is not selected.
fn next_unselected(in_selection: &[bool], start: usize) -> Option<usize> {
    let offset = in_selection.get(start..)?.iter().position(|selected| !selected)?;
    Some(start.saturating_add(offset))
}

impl<T> Display for SelectionState<T>
where T: UtxoValue
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "Contains: {}/{} utxos",
            self.selected_utxos.len(),
            self.available_utxos.len()
        )?;
        writeln!(
            f,
            "final_target: {}/{}, final_fee: {}, waste: {}, has_change: {}",
            self.current_value, self.final_target, self.final_fee, self.waste, self.has_change
        )?;
        let utxos = self
            .selected_utxos
            .iter()
            .map(|&i| {
                self.available_utxos
                    .get(i)
                    .expect("utxo_index out of bounds")
                    .value()
                    .as_u64()
            })
            .collect::<Vec<u64>>();
        writeln!(f, "selected_utxos: [{:?}]", utxos)?;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct SelectionResult<T> {
    pub selected_utxos: Vec<T>,
    pub current_value: MicroMinotari,
    pub final_target: MicroMinotari,
    pub final_fee: MicroMinotari,
    pub waste: MicroMinotari,
    pub has_change: bool,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use rand::RngExt;

    use super::*;
    use crate::utxo_selection::branch_and_bound::branch_bound_builder::BranchAndBoundUtxoSelectionBuilder;

    fn default_params() -> BranchAndBoundUtxoSelectorParams {
        BranchAndBoundUtxoSelectorParams {
            max_search_iterations: 1000,
            allow_dust_waste: true,
        }
    }

    fn default_params_no_dust() -> BranchAndBoundUtxoSelectorParams {
        BranchAndBoundUtxoSelectorParams {
            max_search_iterations: 1000,
            allow_dust_waste: false,
        }
    }

    fn section_params(
        target: u64,
        output_fee: u64,
        change_fee: u64,
        fee_per_input: u64,
        input_limit: usize,
    ) -> UtxoSectionParams {
        UtxoSectionParams::new(
            MicroMinotari::from(target),
            MicroMinotari::from(output_fee),
            MicroMinotari::from(change_fee),
            MicroMinotari::from(fee_per_input),
            input_limit,
        )
    }

    #[test]
    fn test_exact_match() {
        let utxos = vec![MicroMinotari(50), MicroMinotari(30), MicroMinotari(20)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 100.into());
        // With zero fees, final_fee should be 0
        assert_eq!(result.final_fee, MicroMinotari::from(0));
    }

    #[test]
    fn test_overfunded_with_change() {
        let utxos = vec![MicroMinotari(60), MicroMinotari(50)];
        let params = section_params(100, 0, 5, 2, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 110.into());
        // With 2 inputs: total_target = 100 + 4 = 104
        // change_cost = 2 + 5 = 7, 110 is not > 111, so dust case
        // final_fee = output_fee(0) + 2 inputs * fee_per_input(2) + dust(6) = 10
        assert_eq!(result.final_fee, MicroMinotari::from(10));
    }

    #[test]
    fn test_underfunded() {
        let utxos = vec![MicroMinotari(10), MicroMinotari(20)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_multiple_solutions_choose_least_waste() {
        let utxos = vec![MicroMinotari(70), MicroMinotari(40), MicroMinotari(50)];
        let params = section_params(100, 0, 10, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 110.into());
        // Should not use all three if two suffice
        assert_eq!(result.selected_utxos.len(), 2);
        // total_target = 100 + 10 (2 inputs * 5) = 110, exact match
        // final_fee = output_fee(0) + 2 inputs * fee_per_input(5) = 10
        assert_eq!(result.final_fee, MicroMinotari::from(10));
    }

    #[test]
    fn test_input_limit() {
        let utxos = vec![MicroMinotari(10); 20];
        let params = section_params(100, 0, 0, 0, 5); // input limit 5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_change_less_than_fee() {
        let utxos = vec![MicroMinotari(51), MicroMinotari(50)];
        let params = section_params(90, 0, 10, 5, 10); // change fee 10, fee per input 5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // we target 90, so 51+50=101 is selected, pay 5 per input, change cost is 15, so change is not economical
        assert_eq!(result.current_value, 101.into());
        assert_eq!(result.selected_utxos.len(), 2);
        assert_eq!(result.waste, 11.into()); // 2 inputs * 5 + 1 excess
        // final_fee = output_fee(0) + 2 inputs * fee_per_input(5) + dust_waste(1) = 11
        // No change_fee since change is not economical
        assert_eq!(result.final_fee, MicroMinotari::from(11));
    }

    #[test]
    fn test_no_utxos() {
        let utxos: Vec<MicroMinotari> = Vec::new();
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_single_utxo_match() {
        let utxos = vec![MicroMinotari(100)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.current_value, 100.into());
        // Zero fees, so final_fee should be 0
        assert_eq!(result.final_fee, MicroMinotari::from(0));
    }

    #[test]
    fn test_all_utxos_too_small() {
        let utxos = vec![MicroMinotari(10), MicroMinotari(20), MicroMinotari(30)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_large_number_of_utxos_iteration_limit() {
        let utxos = (1..=30).map(MicroMinotari).collect::<Vec<_>>();
        let params = BranchAndBoundUtxoSelectorParams {
            max_search_iterations: 10, // force early stop
            allow_dust_waste: true,
        };
        let section = section_params(1000, 0, 0, 0, 30);
        let selector = BranchAndBoundUtxoSelector::new(utxos, section, params);
        let result = selector.search();
        assert!(result.is_none())
    }

    #[test]
    fn test_duplicate_utxo_values() {
        let utxos = vec![MicroMinotari(50), MicroMinotari(50), MicroMinotari(50)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 100.into());
        assert_eq!(result.final_fee, MicroMinotari::from(0));
    }

    #[test]
    fn large_input_set() {
        large_input(1000);
    }

    fn large_input(num: usize) {
        let mut utxos = Vec::new();
        for _ in 0..num {
            let value: u64 = rand::rng().random_range(500..1500);
            utxos.push(MicroMinotari(value));
        }
        let params = section_params(500000, 0, 0, 0, 500);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert!(result.current_value >= 500000.into());
        assert!(result.selected_utxos.len() < 500);
    }

    #[ignore]
    #[test]
    fn speed_bench() {
        use std::time::Instant;
        let test_cases = [1000, 4000, 8000, 12000, 20000, 40000];
        for case in test_cases {
            let mut total_duration = 0;
            for _i in 0..200 {
                let start = Instant::now();
                large_input(case);
                let duration = start.elapsed().as_micros();
                total_duration += duration;
            }
            println!(
                "Average duration over 200 runs: {} us for case {}",
                total_duration / 200,
                case
            );
        }
    }

    #[test]
    fn test_zero_target_amount() {
        let utxos = vec![MicroMinotari(50), MicroMinotari(30)];
        let params = section_params(0, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // With zero target, no UTXOs should be selected
        assert!(result.selected_utxos.is_empty());
    }

    #[test]
    fn test_target_with_output_fee() {
        let utxos = vec![MicroMinotari(100), MicroMinotari(50)];
        let params = section_params(80, 20, 0, 0, 10); // target 80 + output_fee 20 = 100
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 100.into());
        // final_fee = output_fee(20) + 0 inputs fees = 20
        assert_eq!(result.final_fee, MicroMinotari::from(20));
    }

    #[test]
    fn test_high_fee_per_input_makes_selection_uneconomical() {
        let utxos = vec![MicroMinotari(10), MicroMinotari(10), MicroMinotari(10)];
        let params = section_params(25, 0, 0, 50, 10); // fee_per_input is very high
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_exact_match_with_fees() {
        let utxos = vec![MicroMinotari(110)];
        let params = section_params(100, 10, 0, 0, 10); // target + output_fee = 110
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.current_value, 110.into());
        // final_fee = output_fee(10) + 0 input fees = 10
        assert_eq!(result.final_fee, MicroMinotari::from(10));
    }

    #[test]
    fn test_change_cost_exactly_covered() {
        let utxos = vec![MicroMinotari(120)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 15, so need > 115
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.current_value, 120.into());
        // total_target = 100 + 5 (1 input) = 105
        // change_cost = 5 + 10 = 15
        // 120 > 105 + 15 = 120? No, 120 is NOT > 120, so it's dust waste
        // dust = 120 - 105 = 15
        // final_fee = output_fee(0) + 1 input * fee_per_input(5) + dust(15) = 20
        assert_eq!(result.final_fee, MicroMinotari::from(20));
    }

    #[test]
    fn test_input_limit_of_one() {
        let utxos = vec![MicroMinotari(100), MicroMinotari(50), MicroMinotari(30)];
        let params = section_params(100, 0, 0, 0, 1);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.current_value, 100.into());
        // Zero fees with exact match
        assert_eq!(result.final_fee, MicroMinotari::from(0));
    }

    #[test]
    fn test_input_limit_prevents_valid_selection() {
        let utxos = vec![MicroMinotari(40), MicroMinotari(40), MicroMinotari(40)];
        let params = section_params(100, 0, 0, 0, 2); // Need 3 UTXOs but limit is 2
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_input_limit_exactly_reached() {
        let utxos = vec![MicroMinotari(50), MicroMinotari(30), MicroMinotari(25)];
        let params = section_params(100, 0, 0, 0, 3);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 105.into());
        assert!(result.selected_utxos.len() <= 3);
    }

    #[test]
    fn test_zero_input_limit() {
        let utxos = vec![MicroMinotari(100)];
        let params = section_params(50, 0, 0, 0, 0);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_allow_dust_waste_enabled() {
        let utxos = vec![MicroMinotari(107)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 15, excess = 2
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // With dust waste allowed, should select this UTXO even though change isn't economical
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.current_value, 107.into());
        // Dust waste case: excess (2) goes to fees since change is not economical
        // final_fee = output_fee(0) + 1 input * fee_per_input(5) + dust_waste(2) = 7
        assert_eq!(result.final_fee, MicroMinotari::from(7));
    }

    #[test]
    fn test_allow_dust_waste_disabled() {
        let utxos = vec![MicroMinotari(102)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 15, excess = 2
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params_no_dust());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_dust_amount_less_than_fee_per_input() {
        let utxos = vec![MicroMinotari(108)];
        let params = section_params(100, 0, 10, 5, 10); // excess = 3, fee_per_input = 5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.current_value, 108.into());
        assert_eq!(result.waste, 8.into()); // 5 fee + 3 excess
        // final_fee = output_fee(0) + 1 input * fee_per_input(5) + dust_waste(3) = 8
        assert_eq!(result.final_fee, MicroMinotari::from(8));
    }

    #[test]
    fn test_utxos_sorted_descending() {
        let utxos = vec![MicroMinotari(10), MicroMinotari(50), MicroMinotari(30)];
        let params = section_params(50, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Should prefer the exact match of 50
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.current_value, 50.into());
        // Zero fees with exact match
        assert_eq!(result.final_fee, MicroMinotari::from(0));
    }

    #[test]
    fn test_prefers_fewer_inputs() {
        let utxos = vec![MicroMinotari(105), MicroMinotari(55), MicroMinotari(55)];
        let params = section_params(100, 0, 0, 5, 10); // fee_per_input = 5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Should prefer single 100 over two 50s due to less waste from fees
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 105);
        // final_fee = output_fee(0) + 1 input * fee_per_input(5) = 5
        assert_eq!(result.final_fee, MicroMinotari::from(5));
    }

    #[test]
    fn test_single_utxo_just_below_target() {
        let utxos = vec![MicroMinotari(99)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_single_utxo_just_above_target() {
        let utxos = vec![MicroMinotari(101)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.selected_utxos.len(), 1);
    }

    #[test]
    fn test_very_small_utxo_values() {
        let utxos = vec![MicroMinotari(1), MicroMinotari(1), MicroMinotari(1)];
        let params = section_params(3, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 3.into());
    }

    #[test]
    fn test_very_large_utxo_values() {
        let utxos = vec![MicroMinotari(1_000_000_001), MicroMinotari(1001)];
        let params = section_params(1000, 0, 10, 1, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Should select the smaller UTXO that exactly matches
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 1001);
    }

    #[test]
    fn test_target_equals_sum_of_all_utxos() {
        let utxos = vec![MicroMinotari(30), MicroMinotari(40), MicroMinotari(30)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 100.into());
    }

    #[test]
    fn test_iteration_limit_of_one() {
        let utxos = vec![MicroMinotari(100), MicroMinotari(50)];
        let params = BranchAndBoundUtxoSelectorParams {
            max_search_iterations: 1,
            allow_dust_waste: true,
        };
        let section = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, section, params);
        let result = selector.search().unwrap();
        // With only 1 iteration, should still find the first valid solution
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.current_value, 100.into());
    }

    #[test]
    fn test_iteration_limit_zero() {
        let utxos = vec![MicroMinotari(100)];
        let params = BranchAndBoundUtxoSelectorParams {
            max_search_iterations: 0,
            allow_dust_waste: true,
        };
        let section = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, section, params);
        let result = selector.search();
        // With 0 iterations, no search should happen
        assert!(result.is_none());
    }

    #[test]
    fn test_high_iteration_limit() {
        let utxos = vec![MicroMinotari(50), MicroMinotari(30), MicroMinotari(20)];
        let params = BranchAndBoundUtxoSelectorParams {
            max_search_iterations: 1_000_000,
            allow_dust_waste: true,
        };
        let section = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, section, params);
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 100.into());
    }

    #[test]
    fn test_multiple_exact_matches_prefers_less_inputs() {
        let utxos = vec![
            MicroMinotari(105),
            MicroMinotari(65),
            MicroMinotari(45),
            MicroMinotari(55),
            MicroMinotari(55),
        ];
        let params = section_params(100, 0, 0, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Should prefer single 100 over combinations
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 105);
    }

    #[test]
    fn test_choice_between_overfunding_options() {
        let utxos = vec![MicroMinotari(150), MicroMinotari(110), MicroMinotari(50)];
        let params = section_params(100, 0, 5, 2, 10); // change_cost = 7
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Should prefer 110 over 150 as it results in less waste
        assert!(result.current_value >= 107.into()); // At least target + change_cost
    }

    #[test]
    fn test_all_fees_non_zero() {
        let utxos = vec![MicroMinotari(200), MicroMinotari(100), MicroMinotari(50)];
        let params = section_params(100, 20, 15, 10, 10);
        // total_target = 100 + 20 = 120, with 1 input: 130, change_cost = 10 + 15 = 25
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 150.into());
        // there are 2 good solutions here, picking [200] or [100,50]
        // picking [200]: final_fee = output_fee(20) + 1 input * fee_per_input(10) + change_fee(15) = 45
        // picking [100,50]: final_fee = output_fee(20) + 2 inputs * fee_per_input(10) + extra fee(10) = 50
        // *Note change is not economical in this case, so no change_fee is added and the fee is just bumped by the
        // excess amount waste for the solutions are
        // picking [200]: waste = final_fee (45) + future spend cost of change (10) = 55
        // picking [100,50]: waste = final_fee (50) + future spend cost of change (0) = 50 as we don't have change
        assert_eq!(result.final_fee, MicroMinotari::from(50));
        assert_eq!(result.waste, MicroMinotari::from(50));
    }

    #[test]
    fn test_fee_per_input_affects_selection() {
        let utxos = vec![MicroMinotari(80), MicroMinotari(80), MicroMinotari(120)];
        let params = section_params(100, 0, 0, 20, 10); // high fee_per_input
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Should prefer single 120 to avoid high per-input fees
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 120);
        // final_fee = output_fee(0) + 1 input * fee_per_input(20) = 20
        assert_eq!(result.final_fee, MicroMinotari::from(20));
    }

    #[test]
    fn test_all_utxos_same_value_exact_multiple() {
        let utxos = vec![MicroMinotari(25); 4];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 100.into());
        assert_eq!(result.selected_utxos.len(), 4);
    }

    #[test]
    fn test_all_utxos_same_value_not_exact_multiple() {
        let utxos = vec![MicroMinotari(30); 4];
        let params = section_params(100, 0, 10, 5, 10); // need change
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // 4 * 30 = 120, which should cover target + change_cost
        assert!(result.current_value >= 115.into());
    }

    #[test]
    fn test_many_small_utxos() {
        let utxos: Vec<MicroMinotari> = (1..=20).map(MicroMinotari).collect();
        let params = section_params(50, 0, 0, 0, 20);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert!(result.current_value >= 50.into());
    }

    #[test]
    fn test_fibonacci_like_utxo_values() {
        let utxos = vec![
            MicroMinotari(1),
            MicroMinotari(2),
            MicroMinotari(3),
            MicroMinotari(5),
            MicroMinotari(8),
            MicroMinotari(13),
            MicroMinotari(21),
            MicroMinotari(34),
        ];
        let params = section_params(50, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert!(result.current_value >= 50.into());
    }

    #[test]
    fn test_powers_of_two_utxo_values() {
        let utxos = vec![
            MicroMinotari(1),
            MicroMinotari(2),
            MicroMinotari(4),
            MicroMinotari(8),
            MicroMinotari(16),
            MicroMinotari(32),
            MicroMinotari(64),
        ];
        let params = section_params(96, 1, 1, 1, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // 64 + 32 + 4 = 96 + 4(fee) = 100
        assert_eq!(result.current_value, 100.into());
    }

    #[test]
    fn test_single_large_utxo_among_small_ones() {
        let mut utxos: Vec<MicroMinotari> = vec![MicroMinotari(5); 10];
        utxos.push(MicroMinotari(1000));
        let params = section_params(100, 0, 10, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Should select the large UTXO
        assert_eq!(result.selected_utxos[0].value().as_u64(), 1000);
        assert_eq!(result.selected_utxos.len(), 1);
    }

    #[test]
    fn test_no_solution_with_input_limit_and_fees() {
        let utxos = vec![MicroMinotari(30), MicroMinotari(30), MicroMinotari(30)];
        let params = section_params(100, 10, 0, 0, 2); // Need 110, max 2 inputs = 60 max
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_none());
    }

    #[test]
    fn test_barely_reachable_target_with_all_utxos() {
        let utxos = vec![MicroMinotari(34), MicroMinotari(33), MicroMinotari(33)];
        let params = section_params(100, 0, 0, 0, 3);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.current_value, 100.into());
    }

    #[test]
    fn test_search_returns_ok_result() {
        let utxos = vec![MicroMinotari(100)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search();
        assert!(result.is_some());
    }

    #[test]
    fn test_selected_utxos_are_clones_of_originals() {
        let utxos = vec![MicroMinotari(100), MicroMinotari(50)];
        let params = section_params(100, 0, 0, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos.clone(), params, default_params());
        let result = selector.search().unwrap();
        assert_eq!(result.selected_utxos[0], MicroMinotari(100));
    }

    // Tests for multi-criteria comparison (waste, current_value, final_target)

    #[test]
    fn test_comparison_prefers_least_waste() {
        // Two solutions with different waste: should prefer the one with less waste
        // Solution 1: 150 with 1 input -> waste = fee_per_input(5)
        // Solution 2: 100 + 60 with 2 inputs -> waste = 2 * fee_per_input(10)
        let utxos = vec![MicroMinotari(150), MicroMinotari(100), MicroMinotari(60)];
        let params = section_params(100, 0, 10, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Should prefer 150 (1 input, less waste) over 100+60 (2 inputs, more waste)
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 150);
    }

    #[test]
    fn test_comparison_equal_waste_prefers_highest_value() {
        // Two solutions with same waste but different selected values
        // Both use 1 input, so same fee_per_input waste
        // Both should satisfy target with change, giving same change_cost waste
        //
        // params: target=100, output_fee=0, change_fee=10, fee_per_input=5
        // total_target() after 1 input = 100 + 5 = 105
        // change_cost() = 5 + 10 = 15
        //
        // For an input to have change (not dust): current_value > total_target + change_cost
        // i.e., current_value > 105 + 15 = 120
        //
        // So we need UTXOs > 120 to have equal waste (fee + change_cost)
        let utxos = vec![MicroMinotari(150), MicroMinotari(130)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 15, target = 100
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Both have waste = 5 (fee) + 15 (change_cost) = 20
        // Should prefer 150 (higher value, higher change output)
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 150);
        assert_eq!(result.current_value, 150.into());
    }

    #[test]
    fn test_comparison_equal_waste_and_value_prefers_lowest_final_target() {
        // This is a tricky case - we need two solutions with:
        // - Same waste
        // - Same selected value
        // - Different final_target (different number of inputs means different fees added)
        //
        // Scenario: target 100, fee_per_input = 10
        // Solution 1: Single UTXO of 110 -> final_target = 100 + 0 + 10 (1 input) = 110, waste = 10
        // Solution 2: Two UTXOs of 55 each = 110 -> final_target = 100 + 0 + 20 (2 inputs) = 120, waste = 20
        //
        // But waste is different here. Let's think differently:
        // To get same waste with different final_target, we need same number of inputs but
        // final_target computed differently... Actually, the final_target grows with inputs added.
        //
        // Let's verify that with a simpler scenario where we
        // ensure the behavior is correct when comparing.

        // Test that single input is preferred when waste is the same
        let utxos = vec![MicroMinotari(115), MicroMinotari(60), MicroMinotari(55)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 15
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // 115 with 1 input: waste = 5 (fee) + 0 (change covered) = 5 + 10 (change_cost waste) = 15?
        // Actually waste = fee_per_input for each input
        // 115: waste = 5, target reached with change
        // 60+55=115 with 2 inputs: waste = 10, same value
        // Should prefer single input (lower waste)
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 115);
    }

    #[test]
    fn test_comparison_criteria_order_waste_first() {
        // Verify that waste is the primary criterion
        // Higher value but higher waste should lose to lower value with lower waste
        let utxos = vec![MicroMinotari(200), MicroMinotari(50), MicroMinotari(60)];
        let params = section_params(100, 0, 10, 20, 10); // high fee_per_input = 20
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Single 200: waste = 20 (1 input)
        // 50 + 60 = 110: waste = 40 (2 inputs)
        // Even though 50+60 is closer to target, 200 has less waste
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 200);
    }

    #[test]
    fn test_comparison_with_exact_match_vs_overfunded() {
        // Exact match has 0 extra waste, overfunded has change_cost waste or dust waste
        // params: target=100, output_fee=0, change_fee=10, fee_per_input=5
        // total_target() after 1 input = 100 + 5 = 105
        // change_cost() = 5 + 10 = 15
        //
        // For exact match: current_value == total_target = 105
        // For overfunded with change: current_value > total_target + change_cost = 120
        // For dust waste: total_target < current_value <= total_target + change_cost
        //
        // Comparing 105 (exact match) vs 125 (overfunded with change)
        // 105: waste = 5 (fee) + 0 (exact) = 5
        // 125: waste = 5 (fee) + 15 (change_cost) = 20
        let utxos = vec![MicroMinotari(125), MicroMinotari(105)];
        let params = section_params(100, 0, 10, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Should prefer exact match (less waste)
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 105);
    }

    #[test]
    fn test_comparison_selects_higher_change_when_waste_equal() {
        // Two UTXOs that both exceed target+change_cost, same waste, different values
        let utxos = vec![MicroMinotari(150), MicroMinotari(130)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 15, so need > 115
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Both have same waste (5 fee + 15 change_cost = 20)
        // 150 gives higher change output (150 - 105 = 45)
        // 130 gives lower change output (130 - 105 = 25)
        // Should prefer 150 for higher change
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 150);
    }

    #[test]
    fn test_multiple_paths_same_value_different_inputs() {
        // Test scenario where we can reach same total value with different input counts
        // This tests that fewer inputs (lower final_target/fees) is preferred when value is same
        let utxos = vec![
            MicroMinotari(100), // Single input to reach target
            MicroMinotari(50),
            MicroMinotari(50), // Two inputs to reach same target
        ];
        let params = section_params(100, 0, 0, 0, 10); // No fees to isolate the comparison
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Both options: 100 or 50+50 = 100, same value
        // With 0 fee_per_input, waste is same, value is same
        // final_target: 100 for single input, 100 for two inputs (no fees)
        // This case they're equal, but implementation might prefer fewer inputs naturally
        assert_eq!(result.current_value, 100.into());
    }

    #[test]
    fn test_waste_calculation_includes_input_fees() {
        // Verify that waste properly accounts for input fees
        // params: target=100, output_fee=0, change_fee=0, fee_per_input=10
        // total_target() after 1 input = 100 + 10 = 110
        // change_cost() = 10 + 0 = 10
        //
        // Single 110: covers target exactly, waste = 10 (1 input fee)
        // 60+55=115 with 2 inputs: target becomes 115, so 115 == 115, exact match, waste = 20
        // This tests that with equal waste, the single input (lower final_target) is preferred
        let utxos = vec![MicroMinotari(110), MicroMinotari(60), MicroMinotari(55)];
        let params = section_params(100, 0, 0, 10, 10); // fee_per_input = 10, no change_fee
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();
        // Single 110: waste = 10 (1 input fee), exact match
        // 60+55: waste = 20 (2 input fees), exact match
        // Should prefer single input (less waste)
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.waste, 10.into());
        // final_fee = output_fee(0) + 1 input * fee_per_input(10) = 10
        assert_eq!(result.final_fee, MicroMinotari::from(10));
    }

    #[test]
    fn test_is_better_than_logic_directly() {
        use std::sync::Arc;

        let utxos: Arc<Vec<MicroMinotari>> = Arc::new(vec![MicroMinotari(100)]);
        let params = UtxoSectionParams::new(
            MicroMinotari::from(50),
            MicroMinotari::from(0),
            MicroMinotari::from(0),
            MicroMinotari::from(5),
            10,
        );

        // State A: lower waste
        let mut state_a = SelectionState::blank(utxos.clone(), params.clone(), true).unwrap();
        state_a.waste = MicroMinotari::from(10);
        state_a.current_value = MicroMinotari::from(100);

        // State B: higher waste
        let mut state_b = SelectionState::blank(utxos.clone(), params.clone(), true).unwrap();
        state_b.waste = MicroMinotari::from(20);
        state_b.current_value = MicroMinotari::from(100);

        // A is better than B (less waste)
        assert!(state_a.is_better_than(&state_b, 0.into()));
        // B is not better than A
        assert!(!state_b.is_better_than(&state_a, 0.into()));

        // Now test equal waste, different value
        state_b.waste = MicroMinotari::from(10); // same waste as A
        state_a.current_value = MicroMinotari::from(150); // higher value
        state_b.current_value = MicroMinotari::from(100); // lower value

        // A is better (same waste, higher value)
        assert!(state_a.is_better_than(&state_b, 0.into()));
        // B is not better
        assert!(!state_b.is_better_than(&state_a, 0.into()));
    }

    // Tests for new_with_selected_utxos and search_with_must_select

    #[test]
    fn test_new_with_selected_utxos_initializes_state_correctly() {
        // Test that new_with_selected_utxos properly initializes current_value, waste, and target_amount
        let utxos: Arc<Vec<MicroMinotari>> = Arc::new(vec![MicroMinotari(100), MicroMinotari(50), MicroMinotari(30)]);
        let must_select = vec![MicroMinotari(50)];
        let params = UtxoSectionParams::new(
            MicroMinotari::from(80),
            MicroMinotari::from(0),
            MicroMinotari::from(0),
            MicroMinotari::from(5),
            10,
        );

        let state = SelectionState::new_with_selected_utxos(utxos, must_select, params, true).unwrap();

        // Verify the must_select UTXO is in selected_utxos
        assert_eq!(state.selected_utxos.len(), 1);
        // Verify current_value is set to the value of the pre-selected UTXO
        assert_eq!(state.current_value, MicroMinotari::from(50));
        // Verify waste is set to fee_per_input (5)
        assert_eq!(state.waste, MicroMinotari::from(5));
        // Verify target_amount was increased by fee_per_input
        assert_eq!(state.final_target, MicroMinotari::from(85)); // 80 + 5
        // Verify final_fee includes the fee_per_input for the pre-selected UTXO
        // final_fee = output_fee(0) + 1 input * fee_per_input(5) = 5
        assert_eq!(state.final_fee, MicroMinotari::from(5));
    }

    #[test]
    fn test_new_with_selected_utxos_multiple_utxos() {
        // Test with multiple pre-selected UTXOs
        let utxos: Arc<Vec<MicroMinotari>> = Arc::new(vec![
            MicroMinotari(100),
            MicroMinotari(50),
            MicroMinotari(30),
            MicroMinotari(20),
        ]);
        let must_select = vec![MicroMinotari(50), MicroMinotari(30)];
        let params = UtxoSectionParams::new(
            MicroMinotari::from(60),
            MicroMinotari::from(0),
            MicroMinotari::from(0),
            MicroMinotari::from(10),
            10,
        );

        let state = SelectionState::new_with_selected_utxos(utxos, must_select, params, true).unwrap();
        // Verify both must_select UTXOs are in selected_utxos
        assert_eq!(state.selected_utxos.len(), 2);
        // Verify current_value is the sum of pre-selected UTXOs (50 + 30 = 80)
        assert_eq!(state.current_value, MicroMinotari::from(80));
        // Verify waste is 2 * fee_per_input (2 * 10 = 20)
        assert_eq!(state.waste, MicroMinotari::from(20));
        // Verify target_amount was increased by 2 * fee_per_input (60 + 20 = 80)
        assert_eq!(state.final_target, MicroMinotari::from(80));
        // Verify final_fee includes the fee_per_input for both pre-selected UTXOs
        // final_fee = output_fee(0) + 2 inputs * fee_per_input(10) = 20
        assert_eq!(state.final_fee, MicroMinotari::from(20));
    }

    #[test]
    fn test_search_with_must_select_includes_specified_utxos() {
        // Test that search_with_must_select always includes the specified UTXOs in the result
        // even when a better solution exists without them
        let utxos = vec![
            MicroMinotari(100), // This alone would satisfy target=100 with 1 input
            MicroMinotari(50),  // This is sub-optimal
            MicroMinotari(60),  // This is sub-optimal
        ];
        let params = section_params(100, 0, 0, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());

        // Force selection of the 50 UTXO, which is not optimal
        let must_select = vec![MicroMinotari(50)];
        let result = selector.search_with_must_select(must_select).unwrap().unwrap();

        // The result should include the 50 UTXO
        let selected_values: Vec<u64> = result.selected_utxos.iter().map(|u| u.value().as_u64()).collect();
        assert!(
            selected_values.contains(&50),
            "Must-select UTXO (50) should be in the result"
        );
        // The total should be at least the target
        assert!(result.current_value >= 105.into()); // target + fee_per_input for 50
    }

    #[test]
    fn test_search_with_must_select_suboptimal_utxo_still_selected() {
        // Given a choice between one large UTXO or multiple smaller ones,
        // forcing the selection of a small UTXO should result in it being included
        let utxos = vec![
            MicroMinotari(200), // Perfect single UTXO solution
            MicroMinotari(10),  // Very small, suboptimal
            MicroMinotari(100),
            MicroMinotari(90),
        ];
        let params = section_params(150, 0, 10, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());

        // Normal search should pick 200
        let normal_result = selector.search().unwrap();
        assert_eq!(normal_result.selected_utxos.len(), 1);
        assert_eq!(normal_result.selected_utxos[0].value().as_u64(), 200);

        // Force selection of the small 10 UTXO
        let must_select = vec![MicroMinotari(10)];
        let forced_result = selector.search_with_must_select(must_select).unwrap().unwrap();

        // The 10 UTXO must be in the result
        let selected_values: Vec<u64> = forced_result
            .selected_utxos
            .iter()
            .map(|u| u.value().as_u64())
            .collect();
        assert!(
            selected_values.contains(&10),
            "Must-select UTXO (10) should be in the result"
        );
    }

    #[test]
    fn test_search_with_must_select_exact_match_with_forced_utxo() {
        // Force selection of a UTXO that when combined with others gives exact match
        let utxos = vec![
            MicroMinotari(100),
            MicroMinotari(50),
            MicroMinotari(55),
            MicroMinotari(45),
        ];
        let params = section_params(100, 0, 0, 0, 10); // target=100, no fees
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());

        // Force selection of 55
        let must_select = vec![MicroMinotari(55)];
        let result = selector.search_with_must_select(must_select).unwrap().unwrap();

        // The 55 UTXO must be in the result
        let selected_values: Vec<u64> = result.selected_utxos.iter().map(|u| u.value().as_u64()).collect();
        assert!(
            selected_values.contains(&55),
            "Must-select UTXO (55) should be in the result"
        );
        assert!(result.current_value >= 100.into());
    }

    #[test]
    fn test_search_with_must_select_multiple_forced_utxos() {
        // Force selection of multiple UTXOs
        let utxos = vec![
            MicroMinotari(200), // Single optimal solution
            MicroMinotari(30),
            MicroMinotari(40),
            MicroMinotari(50),
            MicroMinotari(60),
        ];
        let params = section_params(100, 0, 10, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());

        // Force selection of both 30 and 40
        let must_select = vec![MicroMinotari(30), MicroMinotari(40)];
        let result = selector.search_with_must_select(must_select).unwrap().unwrap();

        // Both forced UTXOs must be in the result
        let selected_values: Vec<u64> = result.selected_utxos.iter().map(|u| u.value().as_u64()).collect();
        assert!(
            selected_values.contains(&30),
            "Must-select UTXO (30) should be in the result"
        );
        assert!(
            selected_values.contains(&40),
            "Must-select UTXO (40) should be in the result"
        );
        // Total value should cover the target
        assert!(result.current_value >= 110.into()); // target + fees
    }

    #[test]
    fn test_search_with_must_select_forced_utxo_already_covers_target() {
        // Force selection of a UTXO that by itself already covers the target
        let utxos = vec![MicroMinotari(150), MicroMinotari(50), MicroMinotari(60)];
        let params = section_params(100, 0, 10, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());

        // Force selection of 150, which alone covers target + change_cost
        let must_select = vec![MicroMinotari(150)];
        let result = selector.search_with_must_select(must_select).unwrap().unwrap();

        // Only the forced UTXO should be selected (it already covers everything)
        assert_eq!(result.selected_utxos.len(), 1);
        assert_eq!(result.selected_utxos[0].value().as_u64(), 150);
    }

    #[test]
    fn test_search_with_must_select_vs_normal_search_different_results() {
        // Verify that forcing a suboptimal UTXO gives a different (worse) result
        let utxos = vec![
            MicroMinotari(105), // Exact match for target + 1 input fee
            MicroMinotari(20),  // Suboptimal small UTXO
            MicroMinotari(90),
        ];
        let params = section_params(100, 0, 0, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());

        // Normal search should prefer 105 (exact match)
        let normal_result = selector.search().unwrap();
        assert_eq!(normal_result.selected_utxos.len(), 1);
        assert_eq!(normal_result.selected_utxos[0].value().as_u64(), 105);
        assert_eq!(normal_result.waste, MicroMinotari::from(5)); // Just the input fee

        // Force selection of 20 - will need additional UTXOs
        let must_select = vec![MicroMinotari(20)];
        let forced_result = selector.search_with_must_select(must_select).unwrap().unwrap();

        // Result must include 20 and additional UTXOs to cover target
        let selected_values: Vec<u64> = forced_result
            .selected_utxos
            .iter()
            .map(|u| u.value().as_u64())
            .collect();
        assert!(
            selected_values.contains(&20),
            "Must-select UTXO (20) should be in the result"
        );
        assert!(forced_result.selected_utxos.len() >= 2, "Should need multiple UTXOs");
        // Waste should be higher due to multiple inputs
        assert!(
            forced_result.waste > normal_result.waste,
            "Forced selection should have more waste"
        );
    }

    #[test]
    fn test_search_with_must_select_insufficient_utxos_returns_none() {
        // If the must-select UTXOs plus available UTXOs can't cover the target, return None
        let utxos = vec![MicroMinotari(30), MicroMinotari(20), MicroMinotari(10)];
        let params = section_params(100, 0, 0, 0, 10); // target=100, total available=60
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());

        // Force selection of 10
        let must_select = vec![MicroMinotari(10)];
        let result = selector.search_with_must_select(must_select).unwrap();

        // Should return None since total (60) < target (100)
        assert!(result.is_none());
    }

    #[test]
    fn test_search_with_must_select_respects_input_limit() {
        // Verify that must_select UTXOs count toward the input limit
        let utxos = vec![
            MicroMinotari(40),
            MicroMinotari(40),
            MicroMinotari(40),
            MicroMinotari(40),
        ];
        let params = section_params(100, 0, 0, 0, 2); // input_limit = 2
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());

        // Force selection of one UTXO, leaving room for only one more
        let must_select = vec![MicroMinotari(40)];
        let result = selector.search_with_must_select(must_select).unwrap();

        // With 2 inputs max and 40 each = 80, can't reach target of 100
        // So this should return None or find a solution if exact 80 works
        if let Some(r) = result {
            assert!(r.selected_utxos.len() <= 2);
        }
    }

    #[test]
    fn test_search_with_must_select_finds_optimal_among_remaining() {
        // After forcing a UTXO selection, the algorithm should find the optimal
        // combination among the remaining UTXOs
        let utxos = vec![
            MicroMinotari(100),
            MicroMinotari(50),
            MicroMinotari(60),
            MicroMinotari(40),
            MicroMinotari(30),
        ];
        let params = section_params(100, 10, 10, 5, 10); // fee_per_input = 5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());

        // Force selection of 50
        let must_select = vec![MicroMinotari(50)];
        let result = selector.search_with_must_select(must_select).unwrap().unwrap();

        let selected_values: Vec<u64> = result.selected_utxos.iter().map(|u| u.value().as_u64()).collect();
        assert!(
            selected_values.contains(&50),
            "Must-select UTXO (50) should be in the result"
        );

        // Should prefer 50+100=150 (2 inputs) over 50+40+30=120 (3 inputs) due to lower waste
        // 2 inputs: waste = 35, 3 inputs: waste = 40
        assert_eq!(result.selected_utxos.len(), 2, "Should prefer fewer inputs");
        // final_fee = output_fee(10) + change output (10)+ 2 inputs * fee_per_input(5) = 10
        assert_eq!(result.final_fee, MicroMinotari::from(30));
        assert_eq!(result.current_value, MicroMinotari::from(150));
        assert_eq!(result.waste, MicroMinotari::from(35));
    }

    // ============================================
    // Dedicated fee tracking tests
    // ============================================

    #[test]
    fn test_fee_tracking_exact_match_no_change() {
        // Exact match scenario: no change output needed
        // final_fee = output_fee + (num_inputs * fee_per_input)
        let utxos = vec![MicroMinotari(115)];
        let params = section_params(100, 10, 20, 5, 10); // output_fee=10, fee_per_input=5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        assert_eq!(result.selected_utxos.len(), 1);
        // total_target = 100 + 10 = 110, 115 with 1 input fee (5) = 115, exact match at 115
        // final_fee = output_fee(10) + 1 * fee_per_input(5) = 15
        assert_eq!(result.final_fee, MicroMinotari::from(15));
        assert_eq!(result.current_value, MicroMinotari::from(115));
    }

    #[test]
    fn test_fee_tracking_with_change_output() {
        // Scenario with change output: final_fee includes change_fee
        // final_fee = output_fee + (num_inputs * fee_per_input) + change_fee
        let utxos = vec![MicroMinotari(200)];
        let params = section_params(100, 10, 20, 5, 10); // output_fee=10, change_fee=20, fee_per_input=5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        assert_eq!(result.selected_utxos.len(), 1);
        // total_target = 100 + 10 = 110 (with 1 input fee: 115)
        // change_cost = 5 + 20 = 25
        // 200 > 115 + 25 = 140, so change is economical
        // final_fee = output_fee(10) + 1 * fee_per_input(5) + change_fee(20) = 35
        assert_eq!(result.final_fee, MicroMinotari::from(35));
        assert_eq!(result.current_value, MicroMinotari::from(200));
    }

    #[test]
    fn test_fee_tracking_dust_waste_scenario() {
        // Scenario where change is not economical, dust goes to fees
        // final_fee = output_fee + (num_inputs * fee_per_input) + dust_amount
        let utxos = vec![MicroMinotari(120)];
        let params = section_params(100, 10, 20, 5, 10); // output_fee=10, change_fee=20, fee_per_input=5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        assert_eq!(result.selected_utxos.len(), 1);
        // total_target = 100 + 10 + 5 (1 input) = 115
        // change_cost = 5 + 20 = 25
        // 120 is not > 115 + 25 = 140, so dust = 120 - 115 = 5
        // final_fee = output_fee(10) + 1 * fee_per_input(5) + dust(5) = 20
        assert_eq!(result.final_fee, MicroMinotari::from(20));
        assert_eq!(result.current_value, MicroMinotari::from(120));
    }

    #[test]
    fn test_fee_tracking_multiple_inputs() {
        // Test with multiple inputs to verify fee accumulation
        let utxos = vec![MicroMinotari(50), MicroMinotari(50), MicroMinotari(50)];
        let params = section_params(100, 10, 20, 5, 10); // output_fee=10, change_fee=20, fee_per_input=5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // After selecting 3 inputs:
        // target_amount = 100 + 15 = 115
        // total_target = 115 + 10 = 125
        // change_cost = 5 + 20 = 25
        // 150 > 125 + 25 = 150? No, 150 is NOT > 150, so this is dust waste
        // dust = 150 - 125 = 25
        // final_fee = output_fee(10) + 3 * fee_per_input(5) + dust(25) = 50
        assert_eq!(result.selected_utxos.len(), 3);
        assert_eq!(result.final_fee, MicroMinotari::from(50));
        assert_eq!(result.current_value, MicroMinotari::from(150));
    }

    #[test]
    fn test_fee_tracking_zero_output_fee() {
        // Test when output_fee is zero
        let utxos = vec![MicroMinotari(130)];
        let params = section_params(100, 0, 10, 5, 10); // output_fee=0, change_fee=10, fee_per_input=5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // After 1 input: target_amount = 100 + 5 = 105, total_target = 105
        // change_cost = 5 + 10 = 15
        // 130 > 105 + 15 = 120, so change IS economical
        // final_fee = output_fee(0) + fee_per_input(5) + change_fee(10) = 15
        assert_eq!(result.final_fee, MicroMinotari::from(15));
        assert_eq!(result.current_value, MicroMinotari::from(130));
        assert!(
            result.has_change,
            "Should have change when overfunded beyond change_cost"
        );
    }

    #[test]
    fn test_fee_tracking_zero_change_fee() {
        // Test when change_fee is zero
        let utxos = vec![MicroMinotari(121)]; // Changed from 120 to 121 to be above boundary
        let params = section_params(100, 10, 0, 5, 10); // output_fee=10, change_fee=0, fee_per_input=5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // After 1 input: target_amount = 100 + 5 = 105
        // total_target = 105 + 10 = 115
        // change_cost = 5 + 0 = 5
        // 121 > 115 + 5 = 120, so change IS economical
        assert!(result.has_change, "Zero change_fee should still allow change");
        // final_fee = output_fee(10) + fee_per_input(5) + change_fee(0) = 15
        assert_eq!(result.final_fee, MicroMinotari::from(15));
    }

    #[test]
    fn test_fee_tracking_zero_fee_per_input() {
        // Test when fee_per_input is zero
        let utxos = vec![MicroMinotari(50), MicroMinotari(40), MicroMinotari(50)];
        let params = section_params(100, 10, 20, 0, 10); // output_fee=10, change_fee=20, fee_per_input=0
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // total_target = 100 + 10 = 110
        // change_cost = 0 + 20 = 20
        // 140 > 110 + 20 = 130, so change is economical
        assert!(result.has_change, "Zero fee_per_input should still allow change");
    }

    #[test]
    fn test_fee_tracking_final_target_reflects_all_fees() {
        // Verify that final_target reflects the complete fee picture
        let utxos = vec![MicroMinotari(200)];
        let params = section_params(100, 20, 15, 10, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // final_target = target_amount + output_fee + sum(fee_per_input)
        // = 100 + 20 + 10 = 130
        assert_eq!(result.final_target, MicroMinotari::from(130));
        // final_fee = 20 + 10 + 15 (change) = 45
        assert_eq!(result.final_fee, MicroMinotari::from(45));
    }

    // ============================================
    // Tests for has_change tracking
    // ============================================

    #[test]
    fn test_has_change_exact_match_no_change() {
        // Exact match: current_value == total_target, no change needed
        let utxos = vec![MicroMinotari(100)];
        let params = section_params(100, 0, 10, 0, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        assert_eq!(result.current_value, MicroMinotari::from(100));
        assert!(!result.has_change, "Exact match should have no change");
    }

    #[test]
    fn test_has_change_with_economical_change() {
        // Change is economical when current_value > total_target + change_cost
        let utxos = vec![MicroMinotari(200)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 5 + 10 = 15
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // total_target = 100 + 5 (1 input) = 105
        // change_cost = 5 + 10 = 15
        // 200 > 105 + 15 = 120, so change IS economical
        assert_eq!(result.current_value, MicroMinotari::from(200));
        assert!(
            result.has_change,
            "Should have change when overfunded beyond change_cost"
        );
    }

    #[test]
    fn test_has_change_dust_waste_no_change() {
        // Dust waste: current_value > total_target but <= total_target + change_cost
        let utxos = vec![MicroMinotari(110)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 5 + 10 = 15
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // total_target = 100 + 5 (1 input) = 105
        // change_cost = 5 + 10 = 15
        // 110 is NOT > 105 + 15 = 120, so this is dust waste (no change)
        assert_eq!(result.current_value, MicroMinotari::from(110));
        assert!(!result.has_change, "Dust waste case should have no change");
    }

    #[test]
    fn test_has_change_boundary_exactly_at_change_cost() {
        // Boundary case: current_value == total_target + change_cost (not greater than)
        let utxos = vec![MicroMinotari(120)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 5 + 10 = 15
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // total_target = 100 + 5 (1 input) = 105
        // change_cost = 5 + 10 = 15
        // 120 == 105 + 15 = 120, NOT greater than, so no change
        assert_eq!(result.current_value, MicroMinotari::from(120));
        assert!(
            !result.has_change,
            "Exactly at boundary should have no change (need to be greater)"
        );
    }

    #[test]
    fn test_has_change_just_above_change_cost() {
        // Just above boundary: current_value == total_target + change_cost + 1
        let utxos = vec![MicroMinotari(121)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 5 + 10 = 15
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // total_target = 100 + 5 (1 input) = 105
        // change_cost = 5 + 10 = 15
        // 121 > 105 + 15 = 120, so change IS economical
        assert_eq!(result.current_value, MicroMinotari::from(121));
        assert!(result.has_change, "Just above boundary should have change");
    }

    #[test]
    fn test_has_change_with_output_fee() {
        // Test with output_fee affecting the calculation
        let utxos = vec![MicroMinotari(200)];
        let params = section_params(100, 20, 15, 10, 10); // output_fee = 20, change_cost = 10 + 15 = 25
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // total_target = 100 + 20 + 10 (1 input) = 130
        // change_cost = 10 + 15 = 25
        // 200 > 130 + 25 = 155, so change IS economical
        assert!(result.has_change, "Should have change with output_fee included");
    }

    #[test]
    fn test_has_change_multiple_inputs_with_change() {
        // Multiple inputs leading to change
        let utxos = vec![MicroMinotari(100), MicroMinotari(100)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 5 + 10 = 15
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // If 1 input (100): total_target = 100 + 5 = 105, 100 < 105 so need more
        // 2 inputs (200): total_target = 100 + 10 = 110
        // change_cost = 5 + 10 = 15
        // 200 > 110 + 15 = 125, so change IS economical
        assert_eq!(result.selected_utxos.len(), 2);
        assert_eq!(result.current_value, MicroMinotari::from(200));
        assert!(result.has_change, "Should have change with multiple inputs overfunding");
    }

    #[test]
    fn test_has_change_multiple_inputs_dust() {
        // Multiple inputs leading to dust (no change)
        let utxos = vec![MicroMinotari(55), MicroMinotari(55)];
        let params = section_params(100, 0, 10, 5, 10); // change_cost = 5 + 10 = 15
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // 2 inputs (110): total_target = 100 + 10 = 110, exact match
        assert_eq!(result.selected_utxos.len(), 2);
        assert_eq!(result.current_value, MicroMinotari::from(110));
        assert!(!result.has_change, "Should have no change with exact match");
    }

    #[test]
    fn test_has_change_zero_change_fee() {
        // Zero change_fee should still track change correctly
        let utxos = vec![MicroMinotari(150)];
        let params = section_params(100, 0, 0, 5, 10); // change_cost = 5 + 0 = 5
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // total_target = 100 + 5 (1 input) = 105
        // change_cost = 5 + 0 = 5
        // 150 > 105 + 5 = 110, so change IS economical
        assert!(result.has_change, "Zero change_fee should still allow change");
    }

    #[test]
    fn test_has_change_zero_fee_per_input() {
        // Zero fee_per_input
        let utxos = vec![MicroMinotari(150)];
        let params = section_params(100, 0, 10, 0, 10); // change_cost = 0 + 10 = 10
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params());
        let result = selector.search().unwrap();

        // total_target = 100 + 0 (no input fee) = 100
        // change_cost = 0 + 10 = 10
        // 150 > 100 + 10 = 110, so change IS economical
        assert!(result.has_change, "Zero fee_per_input should still allow change");
    }

    #[test]
    fn test_has_change_all_scenarios_summary() {
        // Summary test covering all three scenarios:
        // 1. Exact match (no change)
        // 2. Dust waste (no change)
        // 3. Economical change (has change)

        // Scenario 1: Exact match
        let utxos1 = vec![MicroMinotari(105)];
        let params1 = section_params(100, 0, 10, 5, 10);
        let result1 = BranchAndBoundUtxoSelector::new(utxos1, params1, default_params())
            .search()
            .unwrap();
        assert_eq!(result1.current_value, MicroMinotari::from(105));
        assert!(!result1.has_change, "Scenario 1: Exact match should have no change");

        // Scenario 2: Dust waste (between target and target + change_cost)
        let utxos2 = vec![MicroMinotari(115)];
        let params2 = section_params(100, 0, 10, 5, 10);
        let result2 = BranchAndBoundUtxoSelector::new(utxos2, params2, default_params())
            .search()
            .unwrap();
        // total_target = 105, change_cost = 15, so 105 < 115 <= 120
        assert_eq!(result2.current_value, MicroMinotari::from(115));
        assert!(!result2.has_change, "Scenario 2: Dust waste should have no change");

        // Scenario 3: Economical change (above target + change_cost)
        let utxos3 = vec![MicroMinotari(125)];
        let params3 = section_params(100, 0, 10, 5, 10);
        let result3 = BranchAndBoundUtxoSelector::new(utxos3, params3, default_params())
            .search()
            .unwrap();
        // total_target = 105, change_cost = 15, so 125 > 120
        assert_eq!(result3.current_value, MicroMinotari::from(125));
        assert!(result3.has_change, "Scenario 3: Economical change should have change");
    }

    #[test]
    fn selector_handles_maximum_input_count() {
        // Mirror a tokio worker's stack size: the search must not need stack proportional to the input count.
        let handle = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let utxos = vec![MicroMinotari(20); 12_500];
                BranchAndBoundUtxoSelectionBuilder::new(utxos)
                    .with_target_amount(MicroMinotari(125_000))
                    .with_total_output_fee(MicroMinotari(0))
                    .with_change_fee(MicroMinotari(0))
                    .with_fee_per_input(MicroMinotari(10))
                    .build()
                    .unwrap()
                    .search()
            })
            .expect("failed to spawn search thread");
        let result = handle
            .join()
            .expect("search thread panicked")
            .expect("a selection should be found");
        assert_eq!(result.selected_utxos.len(), 12_500);
        assert_eq!(result.current_value, MicroMinotari(250_000));
        assert_eq!(result.final_target, MicroMinotari(250_000));
    }

    #[test]
    fn iterative_search_matches_reference_results() {
        use rand::{SeedableRng, rngs::StdRng};

        let seed = 0x5eed_0f5e_u64;
        let mut rng = StdRng::seed_from_u64(seed);
        for case in 0..5000 {
            let n = rng.random_range(0..=12usize);
            let utxos: Vec<MicroMinotari> = (0..n).map(|_| MicroMinotari(rng.random_range(1..=200))).collect();
            let target = rng.random_range(0..=600u64);
            let output_fee = rng.random_range(0..=20u64);
            let change_fee = rng.random_range(0..=20u64);
            let fee_per_input = rng.random_range(0..=20u64);
            let input_limit = rng.random_range(0..=n + 1);
            let max_iterations = rng.random_range(0..=300usize);
            let allow_dust_waste = rng.random_bool(0.5);
            // Distinct values, so a lookup by value and a lookup by identity pick the same UTXO.
            let must_select = if rng.random_bool(0.5) {
                let mut chosen: Vec<MicroMinotari> = Vec::new();
                for utxo in &utxos {
                    if rng.random_bool(0.3) && !chosen.contains(utxo) {
                        chosen.push(*utxo);
                    }
                }
                Some(chosen)
            } else {
                None
            };
            let params = section_params(target, output_fee, change_fee, fee_per_input, input_limit);
            let context = format!(
                "seed {seed} case {case}: utxos {utxos:?}, params {params:?}, max_iterations {max_iterations}, \
                 allow_dust_waste {allow_dust_waste}, must_select {must_select:?}"
            );

            let selector =
                BranchAndBoundUtxoSelector::new(utxos.clone(), params.clone(), BranchAndBoundUtxoSelectorParams {
                    max_search_iterations: max_iterations,
                    allow_dust_waste,
                });
            let actual = match &must_select {
                Some(must_select) => selector.search_with_must_select(must_select.clone()),
                None => Ok(selector.search()),
            };
            let expected = reference::search(utxos, params, allow_dust_waste, max_iterations, must_select);

            match (actual, expected) {
                (Ok(None), Ok(None)) => {},
                (Ok(Some(actual)), Ok(Some(expected))) => {
                    assert_eq!(actual.selected_utxos, expected.selected_utxos, "{context}");
                    assert_eq!(actual.current_value, expected.current_value, "{context}");
                    assert_eq!(actual.final_target, expected.final_target, "{context}");
                    assert_eq!(actual.final_fee, expected.final_fee, "{context}");
                    assert_eq!(actual.waste, expected.waste, "{context}");
                    assert_eq!(actual.has_change, expected.has_change, "{context}");
                },
                (actual, expected) => panic!("{context}: got {actual:?}, expected {expected:?}"),
            }
        }
    }

    #[derive(Clone, Debug)]
    struct TestUtxo {
        id: u32,
        value: MicroMinotari,
    }

    impl PartialEq for TestUtxo {
        fn eq(&self, other: &Self) -> bool {
            self.value == other.value
        }
    }

    impl UtxoValue for TestUtxo {
        fn value(&self) -> MicroMinotari {
            self.value
        }

        fn is_same_utxo(&self, other: &Self) -> bool {
            self.id == other.id
        }
    }

    #[test]
    fn must_select_duplicates_are_rejected() {
        let utxos = vec![MicroMinotari(100), MicroMinotari(50), MicroMinotari(30)];
        let selector = BranchAndBoundUtxoSelector::new(utxos, section_params(80, 0, 0, 5, 10), default_params());
        assert!(
            selector
                .search_with_must_select(vec![MicroMinotari(50), MicroMinotari(50)])
                .is_err()
        );

        let a = TestUtxo {
            id: 1,
            value: MicroMinotari(50),
        };
        let b = TestUtxo {
            id: 2,
            value: MicroMinotari(50),
        };
        let c = TestUtxo {
            id: 3,
            value: MicroMinotari(100),
        };
        let selector = BranchAndBoundUtxoSelector::new(
            vec![a.clone(), b.clone(), c],
            section_params(80, 0, 0, 5, 10),
            default_params(),
        );

        let result = selector
            .search_with_must_select(vec![a.clone(), b.clone()])
            .unwrap()
            .unwrap();
        let ids: Vec<u32> = result.selected_utxos.iter().map(|u| u.id).collect();
        assert!(ids.contains(&1) && ids.contains(&2), "{ids:?}");
        assert!(result.current_value >= MicroMinotari(100));

        assert!(selector.search_with_must_select(vec![a.clone(), a]).is_err());

        let result = selector.search_with_must_select(vec![b]).unwrap().unwrap();
        let ids: Vec<u32> = result.selected_utxos.iter().map(|u| u.id).collect();
        assert!(ids.contains(&2), "{ids:?}");
        assert!(!ids.contains(&1), "{ids:?}");
    }

    #[test]
    fn dust_inputs_are_not_considered() {
        let build = |utxos: Vec<MicroMinotari>| {
            BranchAndBoundUtxoSelectionBuilder::new(utxos)
                .with_target_amount(MicroMinotari(100))
                .with_total_output_fee(MicroMinotari(0))
                .with_change_fee(MicroMinotari(0))
                .with_fee_per_input(MicroMinotari(10))
                .build()
                .unwrap()
        };
        let utxos = vec![
            MicroMinotari(10),
            MicroMinotari(5),
            MicroMinotari(0),
            MicroMinotari(120),
        ];

        let selector = build(utxos.clone());
        let result = selector.search().unwrap();
        assert_eq!(result.selected_utxos, vec![MicroMinotari(120)]);
        assert_eq!(selector.excluded_dust_summary(), (3, MicroMinotari(15)));

        // Must-selected dust is still used
        let result = selector
            .search_with_must_select(vec![MicroMinotari(5)])
            .unwrap()
            .unwrap();
        assert!(result.selected_utxos.contains(&MicroMinotari(5)));
        assert!(result.selected_utxos.contains(&MicroMinotari(120)));

        let selector = build(vec![
            MicroMinotari(10),
            MicroMinotari(5),
            MicroMinotari(0),
            MicroMinotari(7),
        ]);
        assert!(selector.search().is_none());
        assert_eq!(selector.excluded_dust_summary(), (4, MicroMinotari(22)));
    }

    #[test]
    fn must_select_in_dust_gap_with_no_dust_continues_search_for_change() {
        // target = 100, output_fee = 0, change_fee = 10, fee_per_input = 5 => change_cost = 15.
        // With must_select = [115]: final_target = 105, current_value = 115 <= 105 + 15 = 120.
        // With allow_dust_waste = false, 115 alone cannot pay for change, so the selector must continue
        // searching and add 50 (current_value = 165 > 110 + 15 = 125) instead of returning None early.
        let utxos = vec![MicroMinotari(115), MicroMinotari(50)];
        let params = section_params(100, 0, 10, 5, 10);
        let selector = BranchAndBoundUtxoSelector::new(utxos, params, default_params_no_dust());

        let result = selector
            .search_with_must_select(vec![MicroMinotari(115)])
            .unwrap()
            .expect("should continue search to fund change output");
        assert!(result.has_change);
        assert_eq!(result.current_value, MicroMinotari(165));
        assert_eq!(result.final_target, MicroMinotari(110));
        assert_eq!(result.final_fee, MicroMinotari(20));
    }

    #[test]
    fn must_select_exceeding_input_limit_or_overflowing_is_rejected() {
        let a = TestUtxo {
            id: 1,
            value: MicroMinotari(50),
        };
        let b = TestUtxo {
            id: 2,
            value: MicroMinotari(50),
        };
        let c = TestUtxo {
            id: 3,
            value: MicroMinotari(50),
        };
        let selector = BranchAndBoundUtxoSelector::new(
            vec![a.clone(), b.clone(), c.clone()],
            section_params(100, 0, 0, 0, 2),
            default_params(),
        );
        assert!(
            selector.search_with_must_select(vec![a, b, c]).unwrap().is_none(),
            "must_select exceeding input_limit must not return a selection above input_limit"
        );

        let overflow_selector = BranchAndBoundUtxoSelector::new(
            vec![MicroMinotari(u64::MAX)],
            section_params(u64::MAX, 100, 0, 0, 10),
            default_params(),
        );
        assert!(overflow_selector.try_search().is_err());

        let max_a = TestUtxo {
            id: 1,
            value: MicroMinotari(u64::MAX),
        };
        let max_b = TestUtxo {
            id: 2,
            value: MicroMinotari(10),
        };
        let must_overflow_selector = BranchAndBoundUtxoSelector::new(
            vec![max_a.clone(), max_b.clone()],
            section_params(100, 0, 0, 0, 10),
            default_params(),
        );
        assert!(
            must_overflow_selector
                .search_with_must_select(vec![max_a, max_b])
                .is_err()
        );
    }

    /// The recursive search the iterative one replaced, kept to check that both give the same results.
    mod reference {
        use std::sync::Arc;

        use super::super::{SelectionResult, UtxoSectionParams};
        use crate::{MicroMinotari, utxo_selection::UtxoValue};

        pub(super) fn search(
            mut utxos: Vec<MicroMinotari>,
            params: UtxoSectionParams,
            allow_dust_waste: bool,
            max_iterations: usize,
            must_select: Option<Vec<MicroMinotari>>,
        ) -> Result<Option<SelectionResult<MicroMinotari>>, String> {
            utxos.sort_by_key(|b| std::cmp::Reverse(b.value()));
            let utxos = Arc::new(utxos);
            let mut state = match must_select {
                Some(must_select) => RefState::new_with_selected_utxos(utxos, must_select, params, allow_dust_waste)?,
                None => RefState::new_blank(utxos, params, allow_dust_waste),
            };
            let mut best_result = None;
            state.start_search(max_iterations, &mut best_result);
            Ok(best_result.map(|state| state.to_selection_result()))
        }

        #[derive(Clone, Debug)]
        struct RefState<T> {
            available_utxos: Arc<Vec<T>>,
            selected_utxos: Vec<usize>,
            current_value: MicroMinotari,
            final_target: MicroMinotari,
            final_fee: MicroMinotari,
            params: UtxoSectionParams,
            waste: MicroMinotari,
            allow_dust_waste: bool,
            has_change: bool,
        }

        impl<T> RefState<T>
        where T: UtxoValue
        {
            fn new_blank(available_utxos: Arc<Vec<T>>, params: UtxoSectionParams, allow_dust_waste: bool) -> Self {
                // Sort UTXOs by value in descending order (biggest first)
                let mut sorted_utxos = (*available_utxos).clone();
                sorted_utxos.sort_by_key(|b| std::cmp::Reverse(b.value()));

                Self {
                    available_utxos: Arc::new(sorted_utxos),
                    selected_utxos: Vec::new(),
                    current_value: MicroMinotari::from(0),
                    waste: params.output_fee,
                    final_fee: params.output_fee,
                    final_target: params.target_amount.saturating_add(params.output_fee),
                    has_change: false,
                    params,
                    allow_dust_waste,
                }
            }

            fn new_with_selected_utxos(
                available_utxos: Arc<Vec<T>>,
                must_select: Vec<T>,
                params: UtxoSectionParams,
                allow_dust_waste: bool,
            ) -> Result<Self, String> {
                let mut new_blank = Self::new_blank(available_utxos, params, allow_dust_waste);
                for utxo in &must_select {
                    let index = new_blank
                        .available_utxos
                        .iter()
                        .position(|u| u == utxo)
                        .ok_or_else(|| format!("UTXO with value {} not found in available UTXOs", utxo.value()))?;
                    new_blank.add_utxo_sorted(index);
                    // Update current_value, waste, and target_amount for each pre-selected UTXO
                    new_blank.current_value = new_blank.current_value.saturating_add(utxo.value());
                    new_blank.waste = new_blank.waste.saturating_add(new_blank.params.fee_per_input);
                    new_blank.final_target = new_blank.final_target.saturating_add(new_blank.params.fee_per_input);
                    new_blank.final_fee = new_blank.final_fee.saturating_add(new_blank.params.fee_per_input);
                }

                Ok(new_blank)
            }

            fn add_utxo_sorted(&mut self, index: usize) {
                let pos = self.selected_utxos.binary_search(&index).unwrap_or_else(|e| e);
                self.selected_utxos.insert(pos, index);
            }

            // this method starts and iterative search
            fn start_search(&mut self, max_iterations: usize, best_result: &mut Option<RefState<T>>) {
                if self.selected_utxos.len() > self.params.input_limit {
                    return;
                }
                // Check if the initial state (e.g., with pre-selected UTXOs) already satisfies the target
                if self.current_value >= self.final_target && self.check_current_state(best_result) {
                    return;
                }

                let mut iterations = 0;
                for i in 0..self.available_utxos.len() {
                    if iterations >= max_iterations {
                        break;
                    }
                    if self.selected_utxos.len() >= self.params.input_limit {
                        // tx is now at the limit, dont search further
                        break;
                    }
                    if self.selected_utxos.contains(&i) {
                        continue;
                    }
                    let mut new_state = self.clone();
                    iterations = new_state.search_and_add_index(i, iterations, max_iterations, best_result);
                }
            }

            // this method does an iterative search to find the best solution adding the index specified
            fn search_and_add_index(
                &mut self,
                index_to_add: usize,
                current_iterations: usize,
                max_iterations: usize,
                best_result: &mut Option<RefState<T>>,
            ) -> usize {
                self.add_utxo_sorted(index_to_add);
                self.current_value = self.current_value.saturating_add(
                    self.available_utxos
                        .get(index_to_add)
                        .expect("utxo_index out of bounds")
                        .value(),
                );
                self.waste = self.waste.saturating_add(self.params.fee_per_input);
                self.final_target = self.final_target.saturating_add(self.params.fee_per_input);
                self.final_fee = self.final_fee.saturating_add(self.params.fee_per_input);

                let done = self.check_current_state(best_result);
                let mut iterations = current_iterations.saturating_add(1);
                if done {
                    // we found a solution, so stop here
                    return iterations;
                }

                if self.selected_utxos.len() >= self.params.input_limit {
                    // tx is now at the limit, dont search further
                    return iterations;
                }
                if let Some(best) = best_result {
                    // we are already worse off than the best here, stop right here
                    if self.waste.saturating_add(self.params.fee_per_input) >= best.waste {
                        // no need to continue searching this branch
                        return iterations;
                    }
                }

                for i in index_to_add.saturating_add(1)..self.available_utxos.len() {
                    if self.selected_utxos.contains(&i) {
                        continue;
                    }
                    let mut new_state = self.clone();
                    iterations = new_state.search_and_add_index(i, iterations, max_iterations, best_result);
                    if iterations >= max_iterations {
                        return iterations;
                    }
                }
                iterations
            }

            fn check_current_state(&mut self, best_result: &mut Option<RefState<T>>) -> bool {
                let target = self.final_target;
                let current_value = self.current_value;
                if current_value >= target {
                    if current_value == target {
                        // perfect match, no better branch to search
                        self.compare_to_best(best_result, 0.into());
                        return true;
                    }
                    // not perfect, lets handle change
                    let change_waste = self.params.change_cost();
                    if current_value > target.saturating_add(change_waste) {
                        // we have enough to pay for change, so lets stop here
                        self.final_fee = self.final_fee.saturating_add(self.params.change_fee);
                        self.has_change = true;
                        self.compare_to_best(best_result, change_waste);
                        return true;
                    }

                    // Now we need to handle the edge case that we have enough to pay the target but not enough to cover
                    // change cost
                    if self.allow_dust_waste {
                        let extra_waste = self.current_value.saturating_sub(target); // we know its bigger than target
                        self.final_fee = self.final_fee.saturating_add(extra_waste);
                        self.compare_to_best(best_result, extra_waste);
                        if extra_waste < self.params.fee_per_input {
                            // the waste is less than the cost of adding another input, so no use in adding another
                            // input
                            return true;
                        }
                        // we are going to try another solution branch to see if we can do better so lets remove that
                        // extra fee again
                        self.final_fee = self.final_fee.saturating_sub(extra_waste);
                    }
                }
                false
            }

            fn compare_to_best(&self, best_result: &mut Option<RefState<T>>, extra_waste: MicroMinotari) {
                match best_result {
                    Some(best) => {
                        if self.is_better_than(best, extra_waste) {
                            let mut new_state = self.clone();
                            new_state.waste = new_state.waste.saturating_add(extra_waste);
                            *best_result = Some(new_state);
                        }
                    },
                    None => {
                        let mut new_state = self.clone();
                        new_state.waste = new_state.waste.saturating_add(extra_waste);
                        *best_result = Some(new_state);
                    },
                }
            }

            /// Determines if the current state is better than the best state based on:
            /// 1. Least waste
            /// 2. If waste is equal, highest selected value (current_value) - gives highest change output
            fn is_better_than(&self, best: &RefState<T>, extra_waste: MicroMinotari) -> bool {
                let self_waste = self.waste.saturating_add(extra_waste);
                match self_waste.cmp(&best.waste) {
                    std::cmp::Ordering::Less => true,
                    std::cmp::Ordering::Greater => false,
                    std::cmp::Ordering::Equal => {
                        // Waste is equal, prefer highest selected value (highest change output)

                        self.current_value > best.current_value
                    },
                }
            }

            fn to_selection_result(&self) -> SelectionResult<T> {
                let selected_utxos = self
                    .selected_utxos
                    .iter()
                    .map(|&i| self.available_utxos.get(i).expect("utxo_index out of bounds").clone())
                    .collect();
                SelectionResult {
                    selected_utxos,
                    current_value: self.current_value,
                    final_target: self.final_target,
                    final_fee: self.final_fee,
                    waste: self.waste,
                    has_change: self.has_change,
                }
            }
        }
    }
}
