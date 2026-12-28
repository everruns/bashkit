//! Keep recursion that passes filters as arguments bounded (TM-DOS-110).
//!
//! jaq turns a call in tail position into a loop, and a filter argument
//! becomes a closure over the variables of its caller. In `def f(g): f(g)`
//! every turn therefore wraps the previous closure once more. Nothing counts
//! that chain: it holds unmetered memory, and evaluating or freeing it takes
//! one native stack frame per turn, which ends the host process.
//!
//! The program is rewritten before it is compiled:
//! - A filter argument that every recursive call hands on unchanged moves out
//!   of the recursion, so `def f(g; $n): ... f(g; $n - 1)` becomes
//!   `def f(g; $n): def r($n): ... r($n - 1); r($n)`. This runs as deep as a
//!   recursion without filter arguments.
//! - A recursive call that still passes a filter argument, as `f(g | g)` does,
//!   leaves the tail position by becoming `f(g | g) | .`. Each turn then keeps
//!   a live context, which `MAX_JQ_LIVE_CONTEXTS` limits.
//!
//! In jq a filter can only call itself and what encloses or precedes it, so
//! each cycle goes through a call to an enclosing definition. Those are the
//! calls looked at here.

use jaq_core::load::Arena;
use jaq_core::load::lex::StrPart;
use jaq_core::load::parse::{BinaryOp, Def, Pattern, Term};
use jaq_core::path::Part;

/// What a name with its arity stands for at some place in the program.
#[derive(Clone, Copy)]
enum Binding {
    /// Definition by number, and whether the place is inside its body.
    Def { id: usize, open: bool },
    /// Filter parameter of a definition.
    Param { id: usize, index: usize },
}

/// Recursion found in the definition with the same number.
#[derive(Default)]
struct Recursion {
    called: bool,
    /// Per parameter: a filter that every recursive call hands on unchanged.
    constant: Vec<bool>,
    filters: Vec<bool>,
}

impl Recursion {
    fn moves_out(&self) -> bool {
        self.called && self.constant.contains(&true)
    }

    fn grows(&self) -> bool {
        self.called
            && self
                .filters
                .iter()
                .zip(&self.constant)
                .any(|(filter, constant)| *filter && !constant)
    }

    /// Drop the entries of parameters that moved out of the recursion.
    fn keep<T>(&self, items: &mut Vec<T>) {
        let mut constant = self.constant.iter();
        items.retain(|_| !constant.next().copied().unwrap_or(false));
    }
}

struct Walker<'s> {
    scope: Vec<(&'s str, usize, Binding)>,
    /// Definitions entered so far in this pass. Both passes count alike.
    entered: usize,
    recursions: Vec<Recursion>,
    /// Set in the second pass, which changes the program.
    rewrite: Option<&'s Arena>,
}

/// Rewrite `program`; false if it has no recursion that needs it.
pub(super) fn bound_closures<'s>(program: &mut Term<&'s str>, arena: &'s Arena) -> bool {
    let mut walker = Walker {
        scope: Vec::new(),
        entered: 0,
        recursions: Vec::new(),
        rewrite: None,
    };
    walker.term(program);
    if !walker
        .recursions
        .iter()
        .any(|found| found.moves_out() || found.grows())
    {
        return false;
    }
    walker.entered = 0;
    walker.rewrite = Some(arena);
    walker.term(program);
    true
}

fn inner_name(arena: &Arena, id: usize) -> &str {
    // `!` cannot be written in a program, so this hides no other name.
    arena.alloc(format!("!recursion{id}"))
}

impl<'s> Walker<'s> {
    fn resolve(&self, name: &str, arity: usize) -> Option<Binding> {
        let mut scope = self.scope.iter().rev();
        scope
            .find(|(bound, args, _)| *bound == name && *args == arity)
            .map(|(_, _, binding)| *binding)
    }

    fn def(&mut self, def: &mut Def<&'s str>) {
        let id = self.entered;
        self.entered += 1;
        if self.rewrite.is_none() {
            let filters: Vec<bool> = def.args.iter().map(|arg| !arg.starts_with('$')).collect();
            self.recursions.push(Recursion {
                called: false,
                constant: filters.clone(),
                filters,
            });
        }
        let outer = self.scope.len();
        let open = Binding::Def { id, open: true };
        self.scope.push((def.name, def.args.len(), open));
        for (index, arg) in def.args.iter().enumerate() {
            if !arg.starts_with('$') {
                self.scope.push((arg, 0, Binding::Param { id, index }));
            }
        }
        self.term(&mut def.body);
        self.scope.truncate(outer);
        let closed = Binding::Def { id, open: false };
        self.scope.push((def.name, def.args.len(), closed));

        let Some(arena) = self.rewrite else { return };
        let recursion = &self.recursions[id];
        if recursion.moves_out() {
            let mut args = def.args.clone();
            recursion.keep(&mut args);
            let name = inner_name(arena, id);
            let pass_on = args
                .iter()
                .map(|arg| match arg.starts_with('$') {
                    true => Term::Var(*arg),
                    false => Term::Call(*arg, Vec::new()),
                })
                .collect();
            let body = std::mem::take(&mut def.body);
            let inner = Def { name, args, body };
            def.body = Term::Def(vec![inner], Box::new(Term::Call(name, pass_on)));
        }
    }

    fn call(&mut self, term: &mut Term<&'s str>) {
        let Term::Call(name, args) = term else { return };
        let Some(Binding::Def { id, open: true }) = self.resolve(name, args.len()) else {
            return;
        };
        let Some(arena) = self.rewrite else {
            for (index, arg) in args.iter().enumerate() {
                let handed_on = matches!(arg, Term::Call(name, args) if args.is_empty()
                    && matches!(self.resolve(name, 0), Some(Binding::Param { id: of, index: at })
                        if of == id && at == index));
                self.recursions[id].constant[index] &= handed_on;
            }
            self.recursions[id].called = true;
            return;
        };
        let recursion = &self.recursions[id];
        if recursion.moves_out() {
            *name = inner_name(arena, id);
            recursion.keep(args);
        }
        if recursion.grows() {
            let call = Box::new(std::mem::take(term));
            *term = Term::BinOp(call, BinaryOp::Pipe(None), Box::new(Term::Id));
        }
    }

    fn terms<'t>(&mut self, terms: impl IntoIterator<Item = &'t mut Term<&'s str>>)
    where
        's: 't,
    {
        for term in terms {
            self.term(term);
        }
    }

    fn pattern(&mut self, pattern: &mut Pattern<&'s str>) {
        match pattern {
            Pattern::Var(_) => {}
            Pattern::Arr(items) => items.iter_mut().for_each(|item| self.pattern(item)),
            Pattern::Obj(entries) => {
                for (key, value) in entries {
                    self.term(key);
                    self.pattern(value);
                }
            }
        }
    }

    fn term(&mut self, term: &mut Term<&'s str>) {
        match term {
            Term::Id | Term::Recurse | Term::Num(_) | Term::Break(_) | Term::Var(_) => {}
            Term::Str(_, parts) => {
                for part in parts {
                    if let StrPart::Term(term) = part {
                        self.term(term);
                    }
                }
            }
            Term::Arr(items) => self.terms(items.as_deref_mut()),
            Term::Obj(entries) => {
                for (key, value) in entries {
                    self.term(key);
                    self.terms(value);
                }
            }
            Term::Neg(term) | Term::Label(_, term) => self.term(term),
            Term::BinOp(left, op, right) => {
                self.term(left);
                if let BinaryOp::Pipe(Some(pattern)) = op {
                    self.pattern(pattern);
                }
                self.term(right);
            }
            Term::Fold(_, source, pattern, args) => {
                self.term(source);
                self.pattern(pattern);
                self.terms(args);
            }
            Term::TryCatch(body, catch) => {
                self.term(body);
                self.terms(catch.as_deref_mut());
            }
            Term::IfThenElse(branches, otherwise) => {
                for (condition, body) in branches {
                    self.term(condition);
                    self.term(body);
                }
                self.terms(otherwise.as_deref_mut());
            }
            Term::Def(defs, body) => {
                let outer = self.scope.len();
                for def in defs {
                    self.def(def);
                }
                self.term(body);
                self.scope.truncate(outer);
            }
            Term::Call(_, args) => {
                self.terms(args);
                self.call(term);
            }
            Term::Path(head, path) => {
                self.term(head);
                for (part, _) in &mut path.0 {
                    match part {
                        Part::Index(term) => self.term(term),
                        Part::Range(from, to) => self.terms(from.iter_mut().chain(to)),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(term: &Term<&str>) -> String {
        format!("{term:?}") // debug-ok: compares syntax trees
    }

    fn rewritten(program: &str) -> Option<String> {
        let arena = Arena::default();
        let mut term = jaq_core::load::parse(program, |p| p.term()).expect("parses");
        bound_closures(&mut term, &arena).then(|| shown(&term))
    }

    fn parsed(program: &str) -> String {
        shown(&jaq_core::load::parse(program, |p| p.term()).expect("parses"))
    }

    #[test]
    fn recursion_without_filter_arguments_stays() {
        for program in [
            "def f: f; f",
            "def f($n): f($n + 1); f(1)",
            "def f(g): def r: g | r; r; f(1)",
            "def f(g): g; def h(g): f(g | g); h(1)",
            // The inner `f` is another filter.
            "def f(g): def f(h): h; f(g | g); f(1)",
            "def f(g): def f: 1; f; f(1)",
        ] {
            assert_eq!(rewritten(program), None, "{program}");
        }
    }

    #[test]
    fn unchanged_filters_move_out_of_the_recursion() {
        let out = rewritten("def f(g; $n; h): g | f(g; $n - 1; h); f(1; 2; 3)").expect("changed");
        let expected = parsed("def f(g; $n; h): def R($n): g | R($n - 1); R($n); f(1; 2; 3)");
        assert_eq!(out.replace("!recursion0", "R"), expected);
    }

    #[test]
    fn changed_filters_leave_the_tail_position() {
        for (program, expected) in [
            ("def f(g): f(g | g); f(1)", "def f(g): f(g | g) | .; f(1)"),
            // Handed on, but in another place.
            (
                "def f(a; b): f(b; a); f(1; 2)",
                "def f(a; b): f(b; a) | .; f(1; 2)",
            ),
            // Here `g` is not the parameter.
            (
                "def f(g): def g: 1; f(g); f(1)",
                "def f(g): def g: 1; f(g) | .; f(1)",
            ),
            // Through a nested definition.
            (
                "def f(g): def i: f(g + g); i; f(1)",
                "def f(g): def i: f(g + g) | .; i; f(1)",
            ),
            (
                "def f(g; h): f(g; h | h); f(1; 2)",
                "def f(g; h): def R(h): R(h | h) | .; R(h); f(1; 2)",
            ),
        ] {
            let out = rewritten(program).expect(program);
            assert_eq!(out.replace("!recursion0", "R"), parsed(expected));
        }
    }

    #[test]
    fn calls_are_found_everywhere() {
        for place in [
            "[f(g|g)]",
            "{(f(g|g)): 1}",
            "{a: f(g|g)}",
            "-f(g|g)",
            "1 + f(g|g)",
            "f(g|g) as $x | 1",
            ". as {(f(g|g)): $x} | 1",
            "label $l | f(g|g)",
            "reduce f(g|g) as $x (0; 1)",
            "foreach .[] as $x (0; f(g|g); 1)",
            "try f(g|g) catch 1",
            "try 1 catch f(g|g)",
            "if f(g|g) then 1 else 2 end",
            "if 1 then f(g|g) else 2 end",
            "if 1 then 2 else f(g|g) end",
            "def h: f(g|g); h",
            "map(f(g|g))",
            ".[f(g|g)]",
            ".[f(g|g):]",
            ".[:f(g|g)]",
            "\"\\(f(g|g))\"",
            "@json \"\\(f(g|g))\"",
        ] {
            let program = format!("def f(g): {place}; f(1)");
            assert!(rewritten(&program).is_some(), "{place}");
        }
    }
}
