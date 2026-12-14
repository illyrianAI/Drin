//! Keep the source cross-reference representation and live generations.
use super::{parser::UpdateXref, BTreeMap};

#[derive(Default)]
pub(super) struct Changes {
    pub source: UpdateXref,
    pub offsets: BTreeMap<u32, usize>,
}

impl Changes {
    pub fn finish(
        mut self,
        out: &mut Vec<u8>,
        base: usize,
        next_id: u32,
        root: u32,
        info: Option<u32>,
        prev: usize,
    ) -> Result<(), String> {
        let pos = base.checked_add(out.len()).ok_or("PDF size limit exceeded")?;
        let size = next_id.checked_add(u32::from(self.source.stream)).ok_or("PDF object ID limit exceeded")?;
        let mut trailer = format!("/Size {size} /Root {} /Prev {prev}", self.source.reference(root));
        if let Some(id) = info {
            trailer.push_str(&format!(" /Info {}", self.source.reference(id)));
        }
        if self.source.stream {
            self.offsets.insert(next_id, out.len());
            let mut index = String::new();
            let mut rows = Vec::with_capacity(self.offsets.len() * 11);
            for (id, off) in self.offsets {
                let absolute = base.checked_add(off).ok_or("PDF size limit exceeded")?;
                index.push_str(&format!(" {id} 1"));
                rows.push(1);
                rows.extend_from_slice(&(absolute as u64).to_be_bytes());
                rows.extend_from_slice(&self.source.generation(id).to_be_bytes());
            }
            out.extend_from_slice(
                format!(
                    "{next_id} 0 obj\n<< /Type /XRef {trailer} /W [1 8 2] /Index [{index}] /Length {} >>\nstream\n",
                    rows.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(&rows);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        } else {
            out.extend_from_slice(b"xref\n");
            for (id, off) in self.offsets {
                let absolute = base.checked_add(off).ok_or("PDF size limit exceeded")?;
                let generation = self.source.generation(id);
                out.extend_from_slice(format!("{id} 1\n{absolute:010} {generation:05} n \n").as_bytes());
            }
            out.extend_from_slice(format!("trailer\n<< {trailer} >>\n").as_bytes());
        }
        out.extend_from_slice(format!("startxref\n{pos}\n%%EOF\n").as_bytes());
        Ok(())
    }
}
