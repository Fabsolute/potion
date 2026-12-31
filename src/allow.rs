//! The warnings' names, and `@Allow.unused_result`, which silences one.
//!
//! The parser takes every `@Allow.<name>` out of the program ([`Allow`], in
//! `Module::allows` of a file's first declaration) with the lines it is
//! about: the statement, `use` line or declaration below it. Once a file's
//! warnings are known, [`apply`] leaves out those that are allowed where they
//! are, and warns of an `@Allow` that allowed none.
//!
//! `@Allow.unused_result(in_callers: true)` is about the calls of a function
//! instead: it stays an annotation of the function, which the type checker
//! reads as it reads `@deprecated`.

use crate::error::{Span, Warning};

/// The lib module with the annotations (lib/Allow.potion).
pub const MODULE: &str = "Allow";

/// The annotation of a function whose result its callers may leave unused.
pub const IN_CALLERS: &str = "Allow.unused_result";

macro_rules! kinds {
    ($($kind:ident $name:literal,)*) => {
        /// What a warning is about.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        pub enum Kind { $($kind,)* }

        impl Kind {
            pub const ALL: &'static [Kind] = &[$(Kind::$kind,)*];

            /// The name it is shown and allowed by.
            pub fn name(self) -> &'static str {
                match self { $(Kind::$kind => $name,)* }
            }
        }
    };
}

kinds! {
    UnusedResult "unused_result",
    UnusedFunction "unused_function",
    UnusedConst "unused_const",
    UnusedUse "unused_use",
    UnusedExtern "unused_extern",
    UnusedLabel "unused_label",
    UnusedAllow "unused_allow",
    LostChange "lost_change",
    CallToSelf "call_to_self",
    EndlessLoop "endless_loop",
    UselessLast "useless_last",
    VoidSelf "void_self",
    TopicOrder "topic_order",
    PreferConst "prefer_const",
    GrowingList "growing_list",
    UnreachableArm "unreachable_arm",
    TooComplex "too_complex",
    StrayDoc "stray_doc",
    Deprecated "deprecated",
    LonePartial "lone_partial",
    UnknownUse "unknown_use",
    MissingRust "missing_rust",
    NotValidated "not_validated",
}

impl Kind {
    pub fn named(name: &str) -> Option<Kind> {
        Kind::ALL.iter().copied().find(|k| k.name() == name)
    }

    /// Whether it depends on more than the program (what is installed, the
    /// options of a build): then an `@Allow` of it is never told to go.
    fn varies(self) -> bool {
        matches!(self, Kind::MissingRust | Kind::NotValidated)
    }

    /// Whether only a build of the whole program gives it, not the check of
    /// one file (an editor's).
    fn of_program(self) -> bool {
        matches!(self, Kind::LonePartial | Kind::UnknownUse)
    }
}

/// An `@Allow.<name>` in a file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Allow {
    pub kind: Kind,
    /// Its `@`: what it is about starts here.
    pub span: Span,
    /// The token after it.
    pub next: Span,
    /// The last token of what it is about.
    pub end: Span,
}

impl Allow {
    fn covers(&self, w: &Warning) -> bool {
        let at = |s: &Span| (s.line, s.col);
        self.kind == w.kind && self.span.file == w.span.file && at(&self.span) <= at(&w.span) && at(&w.span) <= at(&self.end)
    }
}

/// The names in a list, for messages.
pub fn names() -> String {
    Kind::ALL.iter().map(|k| k.name()).collect::<Vec<_>>().join(", ")
}

/// Leaves out what `allows` (a file's) and `off` (potion.toml's) allow of the
/// file's warnings, and adds one for each of `allows` that has no use.
/// `program`: they are those of a whole program, not of one file alone.
pub fn apply(warnings: &mut [&mut Vec<Warning>], allows: &[Allow], off: &[Kind], program: bool) {
    let mut used = vec![false; allows.len()];
    let mut left_out = |w: &Warning| {
        let mut any = off.contains(&w.kind);
        for (a, used) in allows.iter().zip(&mut used) {
            if a.covers(w) {
                *used = true;
                any = true;
            }
        }
        any
    };
    for ws in warnings.iter_mut() {
        ws.retain(|w| !left_out(w));
    }
    let idle: Vec<Warning> = allows
        .iter()
        .zip(&used)
        .filter(|(a, used)| !**used && !a.kind.varies() && (program || !a.kind.of_program()) && a.kind != Kind::UnusedAllow)
        .map(|(a, _)| Warning::new(Kind::UnusedAllow, format!("there is no `{}` warning to allow here: leave this `@Allow` out", a.kind.name()), a.span))
        .collect();
    // (`@Allow.unused_allow` is for these.)
    let mut idle: Vec<Warning> = idle.into_iter().filter(|w| !off.contains(&w.kind) && !allows.iter().any(|a| a.covers(w))).collect();
    if let Some(first) = warnings.first_mut() {
        first.append(&mut idle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lib_module_has_every_name() {
        let text = include_str!("../lib/Allow.potion");
        for k in Kind::ALL {
            assert!(text.contains(&format!("export function {}(", k.name())), "lib/Allow.potion lacks `{}`", k.name());
        }
        assert_eq!(text.lines().filter(|l| l.starts_with("    export function ")).count(), Kind::ALL.len());
    }
}
