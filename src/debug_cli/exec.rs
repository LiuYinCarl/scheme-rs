//! CLI debugger command execution dispatch (`exec`).

use std::collections::HashSet;

use super::{inspect, CliFrontend, DebugCommand, Flow};
use crate::debug::{ResumeAction, StopContext};
use crate::error::EvalError;
use crate::printer::{pretty_to_string, write_to_string};

impl CliFrontend {
    pub(super) fn exec(
        &mut self,
        ctx: &mut StopContext,
        cmd: DebugCommand,
    ) -> Result<Flow, EvalError> {
        match cmd {
            DebugCommand::Help(topic) => {
                if let Some(topic) = topic {
                    self.print_command_help(&topic)?;
                } else {
                    self.print_help();
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Continue => {
                println!("{}", self.colors.cyan("Continuing."));
                Ok(Flow::Resume(ResumeAction::Continue))
            }
            DebugCommand::Next => Ok(Flow::Resume(ResumeAction::Next)),
            DebugCommand::StepIn => Ok(Flow::Resume(ResumeAction::StepIn)),
            DebugCommand::StepExpr => Ok(Flow::Resume(ResumeAction::StepExpr)),
            DebugCommand::Finish => Ok(Flow::Resume(ResumeAction::StepOut)),
            DebugCommand::Until(line) => match line {
                None => Ok(Flow::Resume(ResumeAction::StepOut)),
                Some(line) => {
                    let cur_line = ctx
                        .frame(self.selected)
                        .and_then(|f| f.span.as_ref())
                        .map(|s| s.start_line);
                    if cur_line == Some(line) {
                        return Ok(Flow::Resume(ResumeAction::Next));
                    }
                    let (id, actual) = self.add_breakpoint(ctx, line, None, None, true);
                    println!(
                        "{}",
                        self.colors.yellow(&format!(
                            "Temporary breakpoint {} at {}:{}",
                            id, self.file, actual
                        ))
                    );
                    Ok(Flow::Resume(ResumeAction::Continue))
                }
            },
            DebugCommand::Up => {
                if self.selected + 1 >= ctx.frames().len() {
                    println!("Already at outermost frame.");
                } else {
                    self.selected += 1;
                    if let Some(f) = ctx.frame(self.selected) {
                        println!(
                            "Selected frame #{} ({})",
                            self.selected,
                            self.colors.cyan(&f.name)
                        );
                    }
                    self.show_current(ctx);
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Down => {
                if self.selected == 0 {
                    println!("Already at innermost frame.");
                } else {
                    self.selected -= 1;
                    if let Some(f) = ctx.frame(self.selected) {
                        println!(
                            "Selected frame #{} ({})",
                            self.selected,
                            self.colors.cyan(&f.name)
                        );
                    }
                    self.show_current(ctx);
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Break { line, condition } => {
                let (id, actual) = self.add_breakpoint(ctx, line, condition, None, false);
                println!(
                    "{}",
                    self.colors
                        .yellow(&format!("Breakpoint {} at {}:{}", id, self.file, actual))
                );
                Ok(Flow::Loop)
            }
            DebugCommand::FuncBreak { name, condition } => {
                let id = self.add_function_breakpoint(ctx, name.clone(), condition);
                println!(
                    "{}",
                    self.colors
                        .yellow(&format!("Breakpoint {} at function {}", id, name))
                );
                Ok(Flow::Loop)
            }
            DebugCommand::Condition { id, condition } => {
                let mut changed = false;
                for bp in self.breakpoints.borrow_mut().iter_mut() {
                    if bp.id == id {
                        bp.condition = condition.clone();
                        changed = true;
                    }
                }
                for bp in self.function_breakpoints.borrow_mut().iter_mut() {
                    if bp.id == id {
                        bp.condition = condition.clone();
                        changed = true;
                    }
                }
                if !changed {
                    return Err(format!("condition: no breakpoint with id {}", id).into());
                }
                self.sync_breakpoints(ctx);
                match condition {
                    Some(c) => println!("Condition of breakpoint {} set to: {}", id, c),
                    None => println!("Condition of breakpoint {} cleared.", id),
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Ignore { id, count } => {
                if !ctx.session.set_ignore(id, count) {
                    return Err(format!("ignore: no breakpoint with id {}", id).into());
                }
                if count == 0 {
                    println!("Ignore count of breakpoint {} cleared.", id);
                } else {
                    println!("Breakpoint {} will ignore the next {} hit(s).", id, count);
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Enable(id) | DebugCommand::Disable(id) => {
                let enable = matches!(cmd, DebugCommand::Enable(_));
                let mut changed = false;
                for bp in self.breakpoints.borrow_mut().iter_mut() {
                    if bp.id == id {
                        bp.enabled = enable;
                        changed = true;
                    }
                }
                for bp in self.function_breakpoints.borrow_mut().iter_mut() {
                    if bp.id == id {
                        bp.enabled = enable;
                        changed = true;
                    }
                }
                if !changed {
                    return Err(format!(
                        "{}: no breakpoint with id {}",
                        if enable { "enable" } else { "disable" },
                        id
                    )
                    .into());
                }
                self.sync_breakpoints(ctx);
                println!(
                    "Breakpoint {} {}.",
                    id,
                    if enable { "enabled" } else { "disabled" }
                );
                Ok(Flow::Loop)
            }
            DebugCommand::TBreak { line, condition } => {
                let (id, actual) = self.add_breakpoint(ctx, line, condition, None, true);
                println!(
                    "{}",
                    self.colors.yellow(&format!(
                        "Temporary breakpoint {} at {}:{}",
                        id, self.file, actual
                    ))
                );
                Ok(Flow::Loop)
            }
            DebugCommand::Dprintf { line, format } => {
                let (id, actual) =
                    self.add_breakpoint(ctx, line, None, Some(format.clone()), false);
                println!(
                    "{}",
                    self.colors.yellow(&format!(
                        "Logpoint {} at {}:{}: {}",
                        id, self.file, actual, format
                    ))
                );
                Ok(Flow::Loop)
            }
            DebugCommand::Delete(arg) => {
                let mut bps = self.breakpoints.borrow_mut();
                match arg {
                    None => {
                        let n = bps.len() + self.function_breakpoints.borrow().len();
                        bps.clear();
                        self.function_breakpoints.borrow_mut().clear();
                        drop(bps);
                        self.temp_ids.clear();
                        self.sync_breakpoints(ctx);
                        println!("Deleted {} breakpoint(s).", n);
                    }
                    Some(s) => {
                        let before = bps.len();
                        let mut removed = 0usize;
                        if let Ok(id) = s.parse::<i64>() {
                            bps.retain(|b| b.id != id);
                            removed += before - bps.len();
                            let fbefore = self.function_breakpoints.borrow().len();
                            self.function_breakpoints
                                .borrow_mut()
                                .retain(|b| b.id != id);
                            removed += fbefore - self.function_breakpoints.borrow().len();
                            if removed == 0 {
                                // Fall back to treating a numeric argument as a line.
                                if let Ok(line) = s.parse::<u32>() {
                                    bps.retain(|b| b.line != line);
                                    removed = before - bps.len();
                                }
                            }
                        } else if let Ok(line) = s.parse::<u32>() {
                            bps.retain(|b| b.line != line);
                            removed = before - bps.len();
                        } else {
                            return Err(format!("delete: expected id or line, got: {}", s).into());
                        }
                        let mut kept: HashSet<i64> = bps.iter().map(|b| b.id).collect();
                        kept.extend(self.function_breakpoints.borrow().iter().map(|b| b.id));
                        self.temp_ids.retain(|id| kept.contains(id));
                        drop(bps);
                        if removed > 0 {
                            self.sync_breakpoints(ctx);
                            println!("Deleted {} breakpoint(s).", removed);
                        } else {
                            println!("No matching breakpoint.");
                        }
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Calls(count) => {
                let records = ctx.session.call_history_snapshot(Some(count.unwrap_or(20)));
                if records.is_empty() {
                    println!("No calls recorded yet.");
                } else {
                    println!("Call history (last {} call(s)):", records.len());
                    let last = records.len() - 1;
                    for (i, rec) in records.iter().enumerate() {
                        let mark = if i == last { ">" } else { " " };
                        let loc = match &rec.span {
                            Some(s) => format!(" at {}:{}:{}", s.file, s.start_line, s.start_col),
                            None => String::new(),
                        };
                        let tail = if rec.tail { " (tail call)" } else { "" };
                        println!(
                            "{} {} {}{}{}",
                            self.colors.yellow(mark),
                            self.colors.dim(&format!("[{}]", i + 1)),
                            self.colors.cyan(&rec.name),
                            self.colors.dim(&loc),
                            self.colors.dim(tail)
                        );
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Capture(name) => {
                let name = match name {
                    Some(n) => n,
                    None => {
                        let n = format!("k{}", self.next_capture_id);
                        self.next_capture_id += 1;
                        n
                    }
                };
                let cont = ctx.capture_continuation()?;
                let loc = ctx
                    .frame(self.selected)
                    .and_then(|f| f.span.as_ref())
                    .map(|s| format!("{}:{}:{}", s.file, s.start_line, s.start_col))
                    .unwrap_or_else(|| "<unknown location>".into());
                self.captures.insert(name.clone(), cont);
                println!("Captured continuation '{}' at {}.", name, loc);
                Ok(Flow::Loop)
            }
            DebugCommand::Resume { name, value } => {
                let Some(target) = self.captures.get(&name).cloned() else {
                    return Err(format!("resume: unknown continuation '{}'", name).into());
                };
                if !ctx.has_continuation() {
                    return Err("resume: no continuation available at this stop".into());
                }
                let value = ctx.evaluate_at(Some(self.selected), &value)?;
                println!(
                    "Resuming continuation '{}' with {}.",
                    name,
                    write_to_string(&value)
                );
                ctx.session.schedule_jump(target, value);
                Ok(Flow::Resume(ResumeAction::Jump))
            }
            DebugCommand::InfoBreakpoints => {
                let bps = ctx.session.breakpoints_snapshot();
                let fn_bps = ctx.session.function_breakpoints_snapshot();
                if bps.is_empty() && fn_bps.is_empty() {
                    println!("No breakpoints.");
                } else {
                    for b in bps {
                        let cond = b
                            .condition
                            .as_deref()
                            .map(|c| format!(" if {}", c))
                            .unwrap_or_default();
                        let hit = b
                            .hit_condition
                            .as_deref()
                            .map(|h| format!(" hit{}", h))
                            .unwrap_or_default();
                        let tail = b
                            .log_message
                            .as_deref()
                            .map(|m| format!(" log={:?}", m))
                            .unwrap_or_default();
                        let ign = if b.ignore > 0 {
                            format!(" ignore={}", b.ignore)
                        } else {
                            String::new()
                        };
                        let off = if b.enabled { "" } else { " disabled" };
                        println!(
                            "{}: {}{}{} (hits: {})",
                            self.colors.yellow(&b.id.to_string()),
                            self.colors.cyan(&format!("{}:{}", b.file, b.line)),
                            self.colors.dim(&format!("{}{}{}{}", cond, hit, tail, ign)),
                            off,
                            self.colors.green(&b.hits.to_string())
                        );
                    }
                    for b in fn_bps {
                        let cond = b
                            .condition
                            .as_deref()
                            .map(|c| format!(" if {}", c))
                            .unwrap_or_default();
                        let tail = b
                            .log_message
                            .as_deref()
                            .map(|m| format!(" log={:?}", m))
                            .unwrap_or_default();
                        let ign = if b.ignore > 0 {
                            format!(" ignore={}", b.ignore)
                        } else {
                            String::new()
                        };
                        let off = if b.enabled { "" } else { " disabled" };
                        println!(
                            "{}: {}{}{} (hits: {})",
                            self.colors.yellow(&b.id.to_string()),
                            self.colors.cyan(&format!("function {}", b.name)),
                            self.colors.dim(&format!("{}{}{}", cond, tail, ign)),
                            off,
                            self.colors.green(&b.hits.to_string())
                        );
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::InfoDisplay => {
                if self.displays.is_empty() {
                    println!("No display expressions.");
                } else {
                    let items: Vec<String> = self
                        .displays
                        .iter()
                        .map(|(id, expr)| {
                            format!("{}: {}", self.colors.yellow(&id.to_string()), expr)
                        })
                        .collect();
                    for item in items {
                        println!("{}", item);
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Backtrace => {
                for (i, f) in ctx.frames().iter().enumerate() {
                    let selected = i == self.selected;
                    let mark = if selected { "*" } else { " " };
                    let idx = format!("#{:<2}", i);
                    let name = if selected {
                        self.colors.paint("1;36", &f.name)
                    } else {
                        self.colors.cyan(&f.name)
                    };
                    let tail = if f.tail { " (tail call)" } else { "" };
                    let loc = match &f.span {
                        Some(s) => {
                            format!(" at {}:{}:{}{}", s.file, s.start_line, s.start_col, tail)
                        }
                        None => tail.to_string(),
                    };
                    if selected {
                        println!(
                            "{} {} {}{}",
                            self.colors.yellow(mark),
                            self.colors.dim(&idx),
                            name,
                            self.colors.dim(&loc)
                        );
                    } else {
                        println!(
                            "{} {} {}{}",
                            mark,
                            self.colors.dim(&idx),
                            name,
                            self.colors.dim(&loc)
                        );
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Frame(n) => {
                if n < ctx.frames().len() {
                    self.selected = n;
                    println!(
                        "Selected frame #{} ({})",
                        n,
                        self.colors.cyan(&ctx.frames()[n].name)
                    );
                    self.show_current(ctx);
                } else {
                    return Err(format!(
                        "frame: no frame {} (have {} frame(s))",
                        n,
                        ctx.frames().len()
                    )
                    .into());
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Locals => {
                self.show_scope(ctx, "Locals")?;
                Ok(Flow::Loop)
            }
            DebugCommand::Globals => {
                self.show_scope(ctx, "Globals")?;
                Ok(Flow::Loop)
            }
            DebugCommand::Print(e) | DebugCommand::Eval(e) => {
                let v = ctx.evaluate_at(Some(self.selected), &e)?;
                println!("{}", write_to_string(&v));
                Ok(Flow::Loop)
            }
            DebugCommand::PrettyPrint(e) => {
                let v = ctx.evaluate_at(Some(self.selected), &e)?;
                println!("{}", pretty_to_string(&v));
                Ok(Flow::Loop)
            }
            DebugCommand::Expand(expr) => {
                let expanded = match expr {
                    Some(e) => ctx.expand_at(Some(self.selected), &e)?,
                    None => ctx.expand_current(Some(self.selected))?,
                };
                println!("{}", pretty_to_string(&expanded));
                Ok(Flow::Loop)
            }
            DebugCommand::Inspect(e) => {
                let v = ctx.evaluate_at(Some(self.selected), &e)?;
                println!("{}", inspect::format_inspect(&self.colors, &v));
                Ok(Flow::Loop)
            }
            DebugCommand::Display(expr) => {
                let id = self.next_display_id;
                self.next_display_id += 1;
                self.displays.push((id, expr.clone()));
                println!(
                    "Display {}: {}",
                    self.colors.yellow(&id.to_string()),
                    self.colors.cyan(&expr)
                );
                self.print_display_value(ctx, id, &expr, self.selected);
                Ok(Flow::Loop)
            }
            DebugCommand::Undisplay(arg) => {
                match arg {
                    None => {
                        let n = self.displays.len();
                        self.displays.clear();
                        println!("Deleted {} display expression(s).", n);
                    }
                    Some(id) => {
                        let before = self.displays.len();
                        self.displays.retain(|(i, _)| *i != id);
                        if self.displays.len() < before {
                            println!("Deleted display {}.", id);
                        } else {
                            println!("No matching display.");
                        }
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::List(line) => {
                let total = self.source_lines.len() as u32;
                let current_line = ctx
                    .frame(self.selected)
                    .and_then(|f| f.span.as_ref())
                    .map(|s| s.start_line);
                let (start, end, marker) = if let Some(center) = line {
                    if center == 0 || center > total {
                        return Err(
                            format!("list: line {} out of range 1..={}", center, total).into()
                        );
                    }
                    (
                        center.saturating_sub(5).max(1),
                        (center + 5).min(total),
                        Some(center),
                    )
                } else if let Some((_, prev_end)) = self.list_last {
                    let start = prev_end + 1;
                    if start > total {
                        println!("(end of file)");
                        return Ok(Flow::Loop);
                    }
                    (start, (start + 9).min(total), current_line)
                } else {
                    let Some(center) = current_line else {
                        return Err("list: no current line; give LINE".into());
                    };
                    if center == 0 || center > total {
                        return Err(
                            format!("list: line {} out of range 1..={}", center, total).into()
                        );
                    }
                    (
                        center.saturating_sub(5).max(1),
                        (center + 5).min(total),
                        Some(center),
                    )
                };
                self.list_last = Some((start, end));
                self.print_source_range(ctx, start, end, marker);
                Ok(Flow::Loop)
            }
            DebugCommand::LongList(line) => {
                let total = self.source_lines.len() as u32;
                let current_line = ctx
                    .frame(self.selected)
                    .and_then(|f| f.span.as_ref())
                    .map(|s| s.start_line);
                let Some(center) = line.or(current_line) else {
                    return Err("longlist: no current line; give LINE".into());
                };
                if center == 0 || center > total {
                    return Err(
                        format!("longlist: line {} out of range 1..={}", center, total).into(),
                    );
                }
                let start = center.saturating_sub(20).max(1);
                let end = (center + 20).min(total);
                self.print_source_range(ctx, start, end, Some(center));
                Ok(Flow::Loop)
            }
            DebugCommand::ListPrev => {
                let Some((prev_start, _)) = self.list_last else {
                    return Err("list: no previous listing".into());
                };
                let end = prev_start.saturating_sub(1);
                if end == 0 {
                    println!("(beginning of file)");
                    return Ok(Flow::Loop);
                }
                let start = end.saturating_sub(9).max(1);
                self.list_last = Some((start, end));
                let current_line = ctx
                    .frame(self.selected)
                    .and_then(|f| f.span.as_ref())
                    .map(|s| s.start_line);
                self.print_source_range(ctx, start, end, current_line);
                Ok(Flow::Loop)
            }
            DebugCommand::Where => {
                if let Some(f) = ctx.frame(self.selected) {
                    println!(
                        "#{} {} at {}",
                        self.selected,
                        self.colors.cyan(&f.name),
                        self.colors.cyan(&self.location_text(f.span.as_ref()))
                    );
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Winds => {
                let winds = ctx.winds();
                if winds.is_empty() {
                    println!("No active dynamic-wind frames.");
                } else {
                    println!("Dynamic-wind chain (outermost to innermost):");
                    for (i, w) in winds.iter().enumerate() {
                        println!(
                            "  #{} {} {}  {} {}",
                            self.colors.yellow(&i.to_string()),
                            self.colors.dim("before:"),
                            w.before,
                            self.colors.dim("after:"),
                            w.after
                        );
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Run => {
                self.restart.set(true);
                self.captures.clear();
                self.next_capture_id = 1;
                println!("{}", self.colors.cyan("Restarting program..."));
                Ok(Flow::Resume(ResumeAction::Abort))
            }
            DebugCommand::Quit => {
                println!("Quit.");
                Ok(Flow::Resume(ResumeAction::Abort))
            }
            DebugCommand::Expr(e) => {
                if e.trim().is_empty() {
                    return Ok(Flow::Loop);
                }
                let v = ctx.evaluate_at(Some(self.selected), &e)?;
                println!("{}", write_to_string(&v));
                Ok(Flow::Loop)
            }
        }
    }
}
