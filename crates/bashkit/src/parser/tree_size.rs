//! Heap bytes behind a syntax tree.
//!
//! The source length says little about it: `:;:;:` takes about 200 bytes of
//! tree per byte of text, ordinary code 20 to 50. Memory limits count this.

use super::ast::*;
use std::mem::size_of;

/// Bytes a value owns outside of itself.
pub(crate) trait TreeSize {
    fn heap(&self) -> usize;
}

macro_rules! sum_fields {
    ($($ty:ty { $($field:ident),* })*) => {$(
        impl TreeSize for $ty {
            fn heap(&self) -> usize {
                0 $(+ self.$field.heap())*
            }
        }
    )*};
}

macro_rules! no_heap {
    ($($ty:ty),*) => {$(
        impl TreeSize for $ty {
            fn heap(&self) -> usize { 0 }
        }
    )*};
}

no_heap!(bool, usize, (usize, usize), ListOperator);

impl TreeSize for String {
    fn heap(&self) -> usize {
        self.capacity()
    }
}

impl<T: TreeSize> TreeSize for Option<T> {
    fn heap(&self) -> usize {
        self.as_ref().map_or(0, T::heap)
    }
}

impl<T: TreeSize> TreeSize for Box<T> {
    fn heap(&self) -> usize {
        size_of::<T>() + (**self).heap()
    }
}

impl<T: TreeSize> TreeSize for Vec<T> {
    fn heap(&self) -> usize {
        self.capacity() * size_of::<T>() + self.iter().map(T::heap).sum::<usize>()
    }
}

impl<T: TreeSize> TreeSize for &[T] {
    fn heap(&self) -> usize {
        size_of_val(*self) + self.iter().map(T::heap).sum::<usize>()
    }
}

impl TreeSize for (ListOperator, Command) {
    fn heap(&self) -> usize {
        self.1.heap()
    }
}

impl TreeSize for (Vec<Command>, Vec<Command>) {
    fn heap(&self) -> usize {
        self.0.heap() + self.1.heap()
    }
}

sum_fields! {
    Script { commands, trailing_error, command_end_lines, command_starts }
    SimpleCommand { name, args, redirects, assignments }
    Pipeline { commands }
    CommandList { first, rest }
    CoprocCommand { name, body }
    TimeCommand { format, output, option_error, command }
    IfCommand { condition, then_branch, elif_branches, else_branch }
    ForCommand { variable, words, body }
    SelectCommand { variable, words, body }
    ArithmeticForCommand { init, condition, step, raw, body }
    WhileCommand { condition, body }
    UntilCommand { condition, body }
    CaseCommand { word, cases }
    CaseItem { patterns, commands }
    FunctionDef { name, body, source }
    Word { parts, part_quoted, raw }
    Redirect { fd_var, target, heredoc_delim }
    Assignment { name, index, value }
}

impl TreeSize for AssignmentValue {
    fn heap(&self) -> usize {
        match self {
            Self::Scalar(word) => word.heap(),
            Self::Array(words) => words.heap(),
        }
    }
}

impl TreeSize for Command {
    fn heap(&self) -> usize {
        match self {
            Self::Simple(c) => c.heap(),
            Self::Pipeline(c) => c.heap(),
            Self::List(c) => c.heap(),
            Self::Compound(c, redirects) => c.heap() + redirects.heap(),
            Self::Function(f) => f.heap(),
        }
    }
}

impl TreeSize for CompoundCommand {
    fn heap(&self) -> usize {
        match self {
            Self::If(c) => c.heap(),
            Self::For(c) => c.heap(),
            Self::ArithmeticFor(c) => c.heap(),
            Self::While(c) => c.heap(),
            Self::Until(c) => c.heap(),
            Self::Case(c) => c.heap(),
            Self::Select(c) => c.heap(),
            Self::Subshell(c) | Self::BraceGroup(c) => c.heap(),
            Self::Arithmetic(text) => text.heap(),
            Self::Time(c) => c.heap(),
            Self::Conditional(words) => words.heap(),
            Self::Coproc(c) => c.heap(),
        }
    }
}

impl TreeSize for ParameterOp {
    fn heap(&self) -> usize {
        match self {
            Self::ReplaceFirst {
                pattern,
                replacement,
            }
            | Self::ReplaceAll {
                pattern,
                replacement,
            } => pattern.heap() + replacement.heap(),
            _ => 0,
        }
    }
}

impl TreeSize for WordPart {
    fn heap(&self) -> usize {
        match self {
            Self::Literal(s)
            | Self::Variable(s)
            | Self::ArithmeticExpansion(s)
            | Self::Length(s)
            | Self::ArrayLength(s)
            | Self::BadSubstitution(s) => s.heap(),
            Self::CompoundAssignment { name, elements, .. } => name.heap() + elements.heap(),
            Self::CommandSubstitution(commands) | Self::ProcessSubstitution { commands, .. } => {
                commands.heap()
            }
            Self::ParameterExpansion {
                name,
                operator,
                operand,
                ..
            } => name.heap() + operator.heap() + operand.heap(),
            Self::IndirectExpansion {
                name,
                operator,
                operand,
                ..
            } => name.heap() + operator.heap() + operand.heap(),
            Self::ArrayAccess { name, index } => name.heap() + index.heap(),
            Self::ArrayIndices { name, .. }
            | Self::PrefixMatch { prefix: name, .. }
            | Self::Transformation { name, .. } => name.heap(),
            Self::Substring {
                name,
                offset,
                length,
            } => name.heap() + offset.heap() + length.heap(),
            Self::IndirectSuffix { name, suffix } => name.heap() + suffix.heap(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Parser;
    use super::*;

    fn size(source: &str) -> usize {
        Parser::new(source).parse().unwrap().heap()
    }

    #[test]
    fn size_follows_the_tree_and_not_the_text() {
        let dense = ":;".repeat(1000);
        let text = format!("echo '{}'", "x".repeat(2000));
        assert!(size(&dense) > 50 * dense.len());
        assert!(size(&text) < 5 * text.len());
    }

    #[test]
    fn every_kind_of_node_counts_what_it_holds() {
        let big = ":;".repeat(200);
        let inner = size(&big);
        for script in [
            "f() { BODY }",
            "{ BODY }",
            "( BODY )",
            "if BODY then :; fi",
            "if :; then BODY elif :; then :; else :; fi",
            "if :; then :; elif BODY then :; fi",
            "if :; then :; else BODY fi",
            "for i in a; do BODY done",
            "for ((;;)); do BODY done",
            "select i in a; do BODY done",
            "while BODY do :; done",
            "until :; do BODY done",
            "case x in x) BODY ;; esac",
            "time { BODY }",
            "coproc { BODY }",
            ": | { BODY }",
            ": && { BODY }",
            "echo $(BODY)",
            "x=$(BODY)",
            "x=($(BODY))",
            "cat <(BODY)",
            "echo > $(BODY)",
            "[[ $(BODY) ]]",
        ] {
            let got = size(&script.replace("BODY", &big));
            // Spare capacity differs between parses, the nodes do not.
            assert!(got * 10 > inner * 6, "{script}: {got} of {inner}");
        }
    }
}
