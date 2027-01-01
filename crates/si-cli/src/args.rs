//! Command-line argument handling, by hand: the tool has a handful of
//! commands and no appetite for a dependency.

/// Parsed arguments: positional words and `--name value` flags.
#[derive(Clone, Debug, Default)]
pub struct Args {
    pub positional: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

impl Args {
    pub fn parse(argv: &[String]) -> Args {
        let mut args = Args::default();
        let mut i = 0;
        while i < argv.len() {
            let a = &argv[i];
            if let Some(name) = a.strip_prefix("--") {
                let value = if i + 1 < argv.len() && !argv[i + 1].starts_with("--") {
                    i += 1;
                    Some(argv[i].clone())
                } else {
                    None
                };
                args.flags.push((name.to_owned(), value));
            } else {
                args.positional.push(a.clone());
            }
            i += 1;
        }
        args
    }

    /// The value of `--name`, if given with one.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.as_deref())
    }

    /// Whether `--name` was given at all.
    pub fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == name)
    }

    /// Every value of `--name`, in order.
    pub fn all(&self, name: &str) -> Vec<&str> {
        self.flags
            .iter()
            .filter(|(n, _)| n == name)
            .filter_map(|(_, v)| v.as_deref())
            .collect()
    }

    /// A copy without positional arguments, for reusing the flags of one
    /// command to open a session.
    pub fn flags_only(&self) -> Args {
        Args {
            positional: Vec::new(),
            flags: self.flags.clone(),
        }
    }

    /// Force `--name value`, replacing any earlier value.
    pub fn set_flag(&mut self, name: &str, value: &str) {
        self.flags.retain(|(n, _)| n != name);
        self.flags.push((name.to_owned(), Some(value.to_owned())));
    }

    /// Refuse unknown flags; they are listed as known ones are.
    pub fn check(&self, known: &[&str]) -> Result<(), String> {
        for (name, _) in &self.flags {
            if !known.contains(&name.as_str()) {
                return Err(format!(
                    "unknown flag --{name}; flags are {}",
                    known
                        .iter()
                        .map(|k| format!("--{k}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        Ok(())
    }
}

/// Print a JSON value.
pub fn print_json(v: &serde_json::Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}
