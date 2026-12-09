use std::io::{self, BufWriter, Write};

use anyhow::Result;

use super::CatalogBudget;

struct BudgetWriter<'a> {
    bytes: Vec<u8>,
    budget: &'a CatalogBudget,
}

impl Write for BudgetWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.budget.charge(bytes.len()).map_err(io::Error::other)?;
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl CatalogBudget {
    /// Charge serialized output before extending its backing vector. Buffer
    /// small serializer writes so they share a single budget reservation.
    pub(crate) fn write_bytes(
        &self,
        encode: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<Vec<u8>> {
        let mut sink = BudgetWriter {
            bytes: Vec::new(),
            budget: self,
        };
        {
            let mut writer = BufWriter::new(&mut sink);
            encode(&mut writer)?;
            writer.flush()?;
        }
        Ok(sink.bytes)
    }
}
