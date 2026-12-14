//! CSV writing with the minimum quoting: only fields that contain a delimiter, quote or line break are quoted.

use formats_core::indexed_csv::push_field_delimited;

/// Appends one record (fields separated by commas, ended by `\n`).
#[cfg(test)]
pub fn write_record<'a>(out: &mut String, fields: impl ExactSizeIterator<Item = &'a str>) {
    write_record_delimited(out, fields, b',');
}

pub fn write_record_delimited<'a>(out: &mut String, fields: impl ExactSizeIterator<Item = &'a str>, delimiter: u8) {
    let lone = fields.len() == 1;
    for (i, field) in fields.enumerate() {
        if i > 0 {
            out.push(char::from(delimiter));
        }
        push_field_delimited(out, field, lone, delimiter);
    }
    out.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(fields: &[&str]) -> String {
        let mut out = String::new();
        write_record(&mut out, fields.iter().copied());
        out
    }

    #[test]
    fn minimal_quoting() {
        assert_eq!(line(&["a", "b c", "é日"]), "a,b c,é日\n");
        assert_eq!(line(&["x,y", "q\"t", "l\nb", "c\rr"]), "\"x,y\",\"q\"\"t\",\"l\nb\",\"c\rr\"\n");
        assert_eq!(line(&["", ""]), ",\n");
        assert_eq!(line(&[""]), "\"\"\n", "a lone empty field is quoted so the line is not blank");
        assert_eq!(line(&[]), "\n");
    }
}
