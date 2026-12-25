//! What clang's syntax tree shows about headers: a precompiled header forgets which private fields are unused so far, and
//! which functions became `consteval`. One dump serves both, as it can take longer than everything else.

use crate::check::{contains, if_ok};
use crate::immediate::is_immediate;
use crate::paths::system_files;
use crate::text::normalised;
use crate::warm::Job;
use crate::{args, fields};
use std::path::Path;
use std::process::{Output, Stdio};
use std::{fs, io};

impl Job {
    /// Lists the private fields that a source might leave unused in `fields`. False if clang already warns about one, or
    /// would forget that a function is `consteval`.
    pub fn syntax_is_kept(
        &self,
        dir: &Path,
        preamble: &[u8],
        preprocessed: &str,
        headers: &[String],
    ) -> io::Result<bool> {
        let mut wants_fields = args::warns_about_fields(self.compile.shared.iter());
        for path in headers {
            wants_fields = wants_fields || normalised(&fs::read(path)?).lines().any(args::turns_on_field_warnings);
        }
        let may_forget = self.may_forget_consteval(preprocessed)?;
        let list = dir.join("fields");
        if !wants_fields && !may_forget {
            return fs::write(list, "").map(|()| true);
        }
        let probe = dir.join("probe.cc");
        fs::write(&probe, preamble)?;
        let mut c = self.clang();
        c.args(self.forced_includes()).args(["-Wno-everything", "-Wunused-private-field", "-Wno-error"]);
        c.args(["-fno-color-diagnostics", "-fsyntax-only", "-Xclang", "-ast-dump", "-x", "c++"]);
        // Far too long to keep in memory.
        let said = fs::File::create(dir.join("field-warnings"))?;
        let mut dump = c.args(self.in_place_of_source(&probe)).stdout(Stdio::piped()).stderr(said).spawn()?;
        let output =
            io::BufReader::with_capacity(1 << 18, dump.stdout.take().ok_or_else(|| io::Error::other("no output"))?);
        let mut forgets = false;
        let at_risk = fields::at_risk(output, &system_files(preprocessed), |line| {
            forgets = forgets || (may_forget && is_immediate(line));
        });
        let status = dump.wait()?;
        let stderr = fs::read(dir.join("field-warnings"))?;
        let warned = contains(&stderr, "[-Wunused-private-field]");
        let is_complete = if_ok(Output { status, stdout: Vec::new(), stderr })?.is_some();
        let at_risk = at_risk?;
        fs::write(list, if wants_fields { at_risk.as_str() } else { "" })?;
        Ok(is_complete && !forgets && !(wants_fields && warned))
    }
}
