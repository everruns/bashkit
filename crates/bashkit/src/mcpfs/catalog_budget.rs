use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde_json::Value;

mod writer;

const MAX_CATALOG_BYTES: usize = 64 * 1024 * 1024;

/// Cumulative discovery and projection allowance, shared by every server in a mount.
#[derive(Clone)]
pub(crate) struct CatalogBudget(Arc<Mutex<usize>>);

impl Default for CatalogBudget {
    fn default() -> Self {
        Self::with_limit(MAX_CATALOG_BYTES)
    }
}

impl CatalogBudget {
    pub(crate) fn with_limit(limit: usize) -> Self {
        Self(Arc::new(Mutex::new(limit)))
    }

    pub(crate) fn remaining(&self) -> usize {
        *self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn charge(&self, bytes: usize) -> Result<()> {
        let mut remaining = self.0.lock().unwrap_or_else(|p| p.into_inner());
        *remaining = remaining
            .checked_sub(bytes)
            .context("catalog exceeds mount byte limit")?;
        Ok(())
    }

    /// Account for the decoded entries and both retained copies of a next cursor
    /// (the pagination set and the next request) before extending either collection.
    pub(crate) fn charge_page(&self, batch: &[Value], cursor: Option<&String>) -> Result<()> {
        // Allow for growth of the aggregate entries vector as pages are appended.
        let slots = size_of_val(batch).saturating_mul(2);
        let mut bytes = batch
            .iter()
            .fold(slots, |n, v| n.saturating_add(heap_bytes(v)));
        if let Some(cursor) = cursor {
            let copy = size_of::<String>().saturating_add(cursor.capacity());
            bytes = bytes.saturating_add(copy.saturating_mul(2));
        }
        self.charge(bytes)
    }
}

// The parent accounts for the inline Value slot. Only walk borrowed children
// of the already-decoded JSON; there is no second encoded or decoded page.
fn heap_bytes(value: &Value) -> usize {
    match value {
        Value::String(s) => s.capacity(),
        Value::Array(items) => {
            let slots = items.capacity().saturating_mul(size_of::<Value>());
            items
                .iter()
                .fold(slots, |n, v| n.saturating_add(heap_bytes(v)))
        }
        Value::Object(fields) => {
            // Allow for a sparsely occupied first map node and spare member
            // slots and links as the object grows. This is a size estimate.
            let slot = size_of::<(String, Value)>() + size_of::<usize>();
            let slots = fields
                .len()
                .saturating_mul(2)
                .saturating_add(if fields.is_empty() { 0 } else { 12 });
            fields
                .iter()
                .fold(slots.saturating_mul(slot), |n, (key, v)| {
                    n.saturating_add(key.capacity())
                        .saturating_add(heap_bytes(v))
                })
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn charges_are_shared_and_failed_reservations_preserve_the_remainder() {
        let budget = CatalogBudget::with_limit(20);
        let other = budget.clone();
        budget.charge(12).unwrap();
        assert!(other.charge(usize::MAX).is_err());
        other.charge(8).unwrap();
        assert_eq!(budget.remaining(), 0);
        assert!(budget.charge(1).is_err());
    }

    #[test]
    fn page_cost_includes_decoded_structure_strings_and_cursors() {
        let budget = CatalogBudget::default();
        let batch = [json!({"sections": ["a", null]})];
        budget.charge_page(&batch, None).unwrap();
        let entries_cost = MAX_CATALOG_BYTES - budget.remaining();
        assert!(entries_cost > size_of_val(&batch) + "sections".len() + 1);
        let cursor = String::from("page-two");
        let cursor_cost = 2 * (size_of::<String>() + cursor.capacity());
        let exact = CatalogBudget::with_limit(entries_cost + cursor_cost);
        exact.charge_page(&batch, Some(&cursor)).unwrap();
        assert_eq!(exact.remaining(), 0);
        let short = CatalogBudget::with_limit(entries_cost + cursor_cost - 1);
        assert!(short.charge_page(&batch, Some(&cursor)).is_err());
        assert_eq!(short.remaining(), entries_cost + cursor_cost - 1);
    }
}
