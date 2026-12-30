//! Implementation of the print() builtin function.

use monty_types::PrintStream;

use crate::{
    args::{ArgValues, FromArgs},
    bytecode::VM,
    defer_drop,
    exception_private::{ExcType, RunResult, SimpleException},
    intern::StaticStrings,
    py_value::PyValue,
    types::PyTrait,
    value::{Marker, Value},
};
// bashkit fork: extra imports for the sys.stdout/stderr stream methods
// (`stdio_call_attr`) added below.
use crate::{
    bytecode::CallResult,
    exception_private::ExcTypeExt,
    heap::DropWithContext,
    types::{Type, file::extract_str_payload},
    value::EitherStr,
};

/// Implementation of the print() builtin function.
///
/// Supports the following keyword arguments:
/// - `sep`: separator between values (default: " ")
/// - `end`: string appended after the last value (default: "\n")
/// - `file`: `sys.stdout` (the default) or `sys.stderr`; anything else raises
///   `TypeError`, since Monty has no file objects to write into
/// - `flush`: whether to flush the stream (accepted but ignored — Monty
///   doesn't buffer stdout)
pub fn builtin_print(vm: &mut VM<'_>, args: ArgValues) -> RunResult<Value> {
    let PrintArgs {
        objects,
        sep,
        end,
        file,
        flush: _,
    } = PrintArgs::from_args(args, vm)?;
    defer_drop!(objects, vm);
    defer_drop!(sep, vm);
    defer_drop!(end, vm);
    defer_drop!(file, vm);

    // `sep` and `end` are checked before `file` because CPython reports them in
    // that order: `print(x, sep=1, file=3)` raises about `sep`, not the file.
    let sep_str = extract_string_kwarg(sep, "sep", vm)?;
    let end_str = extract_string_kwarg(end, "end", vm)?;
    let stream = print_stream(file, vm)?;

    let mut first = true;
    for value in objects.as_slice() {
        if first {
            first = false;
        } else if let Some(sep) = &sep_str {
            vm.print_writer.write(stream, sep.as_str().into())?;
        } else {
            vm.print_writer.push(stream, ' ')?;
        }
        let s = value.py_str(vm)?;
        defer_drop!(s, vm);
        // Resolve the `str` `Value` against the heap/interns tables directly so
        // the `&str` borrow stays disjoint from the `&mut vm.print_writer` write.
        vm.print_writer.write(
            stream,
            s.as_str_heap(vm.heap, vm.interns).expect("py_str returns str").into(),
        )?;
    }

    if let Some(end) = end_str {
        vm.print_writer.write(stream, end.into())?;
    } else {
        vm.print_writer.push(stream, '\n')?;
    }

    Ok(Value::None)
}

/// Resolves the `file` kwarg to the stream `print()` should write to.
///
/// `sys.stdout` and `sys.stderr` are opaque markers rather than file objects
/// (see `limitations/sys.md`), so they are matched by identity. Any other
/// value, including a class defining `write()`, has nothing to write into.
fn print_stream(file: &Value, vm: &VM<'_>) -> RunResult<PrintStream> {
    match file {
        Value::None | Value::Marker(Marker(StaticStrings::Stdout)) => Ok(PrintStream::Stdout),
        Value::Marker(Marker(StaticStrings::Stderr)) => Ok(PrintStream::Stderr),
        _ => Err(SimpleException::new_msg(
            ExcType::TypeError,
            format!(
                "print() 'file' argument must be sys.stdout or sys.stderr, not {}",
                file.py_type_name(vm)
            ),
        )
        .into()),
    }
}

/// bashkit fork: method dispatch for the `sys.stdout` / `sys.stderr` markers,
/// so scripts can write through the streams instead of only `print()`.
///
/// Methods and no-arg queries on the `sys.stdout` / `sys.stderr` markers.
///
/// The standard streams are opaque markers rather than file objects (see the
/// note on [`print_stream`]), so there is no `_io.TextIOWrapper` to carry a
/// method table. This routes the writable `TextIOBase` surface — `write`,
/// `flush`, and the capability predicates — to the VM's print writer, so
/// `sys.stdout.write("x")` and friends work the way scripts expect instead of
/// raising `AttributeError`. `marker` is always a stdout/stderr marker; the
/// caller (`PyValue::py_call_attr`) matches those before dispatching here.
pub(crate) fn stdio_call_attr(
    marker: Marker,
    attr: &EitherStr,
    args: ArgValues,
    vm: &mut VM<'_>,
) -> RunResult<CallResult> {
    let stream = match marker.0 {
        StaticStrings::Stdout => PrintStream::Stdout,
        StaticStrings::Stderr => PrintStream::Stderr,
        // Unreachable: only stdout/stderr markers are dispatched here.
        _ => {
            args.drop_with(vm);
            return Err(ExcType::attribute_error(Type::TextIOWrapper, attr.as_str(vm.interns)));
        }
    };

    // Owned so the method match doesn't hold an `interns` borrow across the
    // `&mut vm` argument handling below.
    let method = attr.as_str(vm.interns).to_owned();
    match method.as_str() {
        // `write(s)` writes `s` verbatim (no added newline) and returns the
        // number of characters written, like CPython's text stream.
        "write" => {
            let data = args.get_one_arg("write", vm.heap)?;
            defer_drop!(data, vm);
            if !data.is_str(vm.heap) {
                return Err(ExcType::type_error(format!(
                    "write() argument must be str, not {}",
                    data.py_type_name(vm)
                )));
            }
            let text = extract_str_payload(data, vm).expect("is_str guard accepted a str value");
            let count = text.chars().count() as i64;
            vm.print_writer.write(stream, text.into())?;
            Ok(CallResult::Value(Value::Int(count)))
        }
        // No buffering to flush — accept and no-op, like `print(flush=...)`.
        "flush" => {
            args.check_zero_args("flush", vm.heap)?;
            Ok(CallResult::Value(Value::None))
        }
        "writable" => {
            args.check_zero_args("writable", vm.heap)?;
            Ok(CallResult::Value(Value::Bool(true)))
        }
        "readable" => {
            args.check_zero_args("readable", vm.heap)?;
            Ok(CallResult::Value(Value::Bool(false)))
        }
        "seekable" => {
            args.check_zero_args("seekable", vm.heap)?;
            Ok(CallResult::Value(Value::Bool(false)))
        }
        "isatty" => {
            args.check_zero_args("isatty", vm.heap)?;
            Ok(CallResult::Value(Value::Bool(false)))
        }
        // The real file descriptors behind the standard streams.
        "fileno" => {
            args.check_zero_args("fileno", vm.heap)?;
            let fd = match stream {
                PrintStream::Stdout => 1,
                PrintStream::Stderr => 2,
            };
            Ok(CallResult::Value(Value::Int(fd)))
        }
        _ => {
            args.drop_with(vm);
            Err(ExcType::attribute_error(Type::TextIOWrapper, &method))
        }
    }
}

/// Argument shape for `print(*objects, sep=' ', end='\n', file=sys.stdout, flush=False)`.
///
/// Every kwarg is held as a raw `Value` so the caller can do the
/// "must be None or str" coercion inline, and so `flush` can be accepted
/// without forcing a type check. `file` is resolved by `print_stream`.
#[derive(FromArgs)]
#[from_args(name = "print")]
struct PrintArgs {
    #[from_args(varargs)]
    objects: Vec<Value>,
    #[from_args(default = Value::None)]
    sep: Value,
    #[from_args(default = Value::None)]
    end: Value,
    #[from_args(default = Value::None)]
    file: Value,
    /// Accepted from Python for CPython compatibility but never consumed:
    /// Monty doesn't buffer stdout, so there is nothing to flush.
    #[expect(dead_code, reason = "accepted but ignored — Monty doesn't buffer stdout")]
    #[from_args(default = Value::None)]
    flush: Value,
}

/// Extracts a string value from a print() kwarg.
///
/// The kwarg can be None (returns None) or a string (returns Some).
/// Raises TypeError for other types.
fn extract_string_kwarg(value: &Value, name: &str, vm: &VM<'_>) -> RunResult<Option<String>> {
    match value.py_value(vm) {
        PyValue::None => Ok(None),
        PyValue::Str(string) => Ok(Some(string.as_str(vm).to_owned())),
        _ => Err(SimpleException::new_msg(
            ExcType::TypeError,
            format!("{} must be None or a string, not {}", name, value.py_type_name(vm)),
        )
        .into()),
    }
}
