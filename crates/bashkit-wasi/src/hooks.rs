//! The host's hooks through the `bashkit_wasi.hook` import, for the points it listens to.

use std::collections::HashSet;

use bashkit::BashBuilder;
use bashkit::hooks::{
    ErrorEvent, ExecInput, ExecOutput, ExitEvent, HookAction, HttpRequestEvent, HttpResponseEvent,
    Interceptor, ToolEvent, ToolResult,
};

use crate::host;
use crate::wire::{Reader, Writer};

/// Encoded as the README says; `POINT` is the name of the point there.
trait Event: Sized + Send + 'static {
    const POINT: &'static str;
    fn write(&self, w: &mut Writer);
    fn read(r: &mut Reader) -> Result<Self, String>;
}

fn strings(w: &mut Writer, values: &[String]) {
    w.u32(values.len() as u32);
    for v in values {
        w.str(v);
    }
}

fn read_strings(r: &mut Reader) -> Result<Vec<String>, String> {
    (0..r.u32()?).map(|_| r.str()).collect()
}

fn headers(w: &mut Writer, headers: &[(String, String)]) {
    w.u32(headers.len() as u32);
    for (name, value) in headers {
        w.str(name).str(value);
    }
}

fn read_headers(r: &mut Reader) -> Result<Vec<(String, String)>, String> {
    (0..r.u32()?).map(|_| Ok((r.str()?, r.str()?))).collect()
}

impl Event for ExecInput {
    const POINT: &str = "before_exec";
    fn write(&self, w: &mut Writer) {
        w.str(&self.script);
    }
    fn read(r: &mut Reader) -> Result<Self, String> {
        Ok(ExecInput { script: r.str()? })
    }
}

impl Event for ExecOutput {
    const POINT: &str = "after_exec";
    fn write(&self, w: &mut Writer) {
        w.str(&self.script)
            .str(&self.stdout)
            .str(&self.stderr)
            .u32(self.exit_code as u32);
    }
    fn read(r: &mut Reader) -> Result<Self, String> {
        Ok(ExecOutput {
            script: r.str()?,
            stdout: r.str()?,
            stderr: r.str()?,
            exit_code: r.i32()?,
        })
    }
}

impl Event for ToolEvent {
    const POINT: &str = "before_tool";
    fn write(&self, w: &mut Writer) {
        w.str(&self.name);
        strings(w, &self.args);
    }
    fn read(r: &mut Reader) -> Result<Self, String> {
        Ok(ToolEvent {
            name: r.str()?,
            args: read_strings(r)?,
        })
    }
}

impl Event for ToolResult {
    const POINT: &str = "after_tool";
    fn write(&self, w: &mut Writer) {
        w.str(&self.name)
            .str(&self.stdout)
            .u32(self.exit_code as u32);
    }
    fn read(r: &mut Reader) -> Result<Self, String> {
        Ok(ToolResult {
            name: r.str()?,
            stdout: r.str()?,
            exit_code: r.i32()?,
        })
    }
}

impl Event for HttpRequestEvent {
    const POINT: &str = "before_http";
    fn write(&self, w: &mut Writer) {
        w.str(&self.method).str(&self.url);
        headers(w, &self.headers);
    }
    fn read(r: &mut Reader) -> Result<Self, String> {
        Ok(HttpRequestEvent {
            method: r.str()?,
            url: r.str()?,
            headers: read_headers(r)?,
        })
    }
}

impl Event for HttpResponseEvent {
    const POINT: &str = "after_http";
    fn write(&self, w: &mut Writer) {
        w.str(&self.url).u32(self.status as u32);
        headers(w, &self.headers);
    }
    fn read(r: &mut Reader) -> Result<Self, String> {
        Ok(HttpResponseEvent {
            url: r.str()?,
            status: r.u32()? as u16,
            headers: read_headers(r)?,
        })
    }
}

impl Event for ErrorEvent {
    const POINT: &str = "on_error";
    fn write(&self, w: &mut Writer) {
        w.str(&self.message);
    }
    fn read(r: &mut Reader) -> Result<Self, String> {
        Ok(ErrorEvent { message: r.str()? })
    }
}

impl Event for ExitEvent {
    const POINT: &str = "on_exit";
    fn write(&self, w: &mut Writer) {
        w.u32(self.code as u32);
    }
    fn read(r: &mut Reader) -> Result<Self, String> {
        Ok(ExitEvent { code: r.i32()? })
    }
}

/// The host answers a cancel flag, then the event or the reason to cancel.
fn interceptor<E: Event>() -> Interceptor<E> {
    Box::new(|event: E| {
        let mut w = Writer::default();
        w.str(E::POINT);
        event.write(&mut w);
        let reply = host::hook(w);
        let mut r = Reader::new(&reply);
        let action = match r.bool() {
            Ok(false) => E::read(&mut r).map(HookAction::Continue),
            Ok(true) => r.str().map(HookAction::Cancel),
            Err(e) => Err(e),
        };
        action.unwrap_or_else(|e| HookAction::Cancel(format!("hook: {e}")))
    })
}

/// Registers an interceptor for each point the host has hooks for.
pub fn register(
    mut builder: BashBuilder,
    mut points: HashSet<String>,
) -> Result<BashBuilder, String> {
    let mut on = |point: &str| points.remove(point);
    if on(ExecInput::POINT) {
        builder = builder.before_exec(interceptor::<ExecInput>());
    }
    if on(ExecOutput::POINT) {
        builder = builder.after_exec(interceptor::<ExecOutput>());
    }
    if on(ToolEvent::POINT) {
        builder = builder.before_tool(interceptor::<ToolEvent>());
    }
    if on(ToolResult::POINT) {
        builder = builder.after_tool(interceptor::<ToolResult>());
    }
    if on(HttpRequestEvent::POINT) {
        builder = builder.before_http(interceptor::<HttpRequestEvent>());
    }
    if on(HttpResponseEvent::POINT) {
        builder = builder.after_http(interceptor::<HttpResponseEvent>());
    }
    if on(ErrorEvent::POINT) {
        builder = builder.on_error(interceptor::<ErrorEvent>());
    }
    if on(ExitEvent::POINT) {
        builder = builder.on_exit(interceptor::<ExitEvent>());
    }
    match points.iter().next() {
        Some(point) => Err(format!("unknown hook point {point}")),
        None => Ok(builder),
    }
}
