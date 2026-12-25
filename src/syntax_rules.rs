//! syntax-rules: pattern matching (with nested ellipses), template expansion,
//! and hygiene via renaming of template-introduced identifiers.
//!
//! # 设计要点
//!
//! 展开一个宏分三步：
//! 1. 模式匹配（match_pat/match_seq）：把使用处 form 按 pattern 的结构
//!    分解，收集"模式变量 → 匹配到的子形式"的绑定。字面量按
//!    free-identifier=? 比较（看绑定而不是名字），`_` 匹配一切，
//!    其余 datum 模式按 equal? 比较（R5RS 4.3.2）。
//! 2. ellipsis：模式里 `x ...` 表示 x 可重复，匹配结果是每层 ellipsis
//!    套一层的 MatchTree::Many 树；零次重复也必须把模式变量绑定为空序列
//!    （否则模板里的 `x ...` 会找不到变量）。模板里 `x ...`（可多个
//!    ellipsis 叠加以对应嵌套深度）按同一索引迭代展开。
//! 3. 模板展开（expand_tmpl）：模式变量原样替换；其余标识符是"宏引入
//!    的"，要做卫生重命名（rename_sym，记录原名与定义处环境）。例外是
//!    `(quote ...)` 内部——那里面的标识符是数据不是代码，必须保持字面
//!    不变；`(... ...)` 是转义写法，表示原样输出省略号。
//!
//! 辅助语法（else、=>、unquote、ellipsis 本身）在使用处被重新绑定后就
//! 失去特殊含义，判定方式是 env.rs 的 aux_name：沿重命名链找回原始
//! 名字，同时确认它在当前环境没有被局部绑定。
//!
//! pattern 的合法性（重复模式变量、同层多个 ellipsis、ellipsis/`_` 混入
//! literals 等，R5RS 均规定为 error）在 parse_transformer 定义期一次性
//! 校验，而不是留到匹配期静默错切或展开期报诡异错误。

use crate::error::{ErrorKind, EvalError};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::env::{free_id_eq, resolve, Env, Meaning};
use crate::printer::write_to_string;
use crate::value::{
    cons, get_rename, intern, list_to_vec, rename_sym, scm_equal, sym_str, Sym, Value,
};

pub struct Transformer {
    pub ellipsis: Sym,
    /// True when the transformer explicitly named `<ellipsis>` in
    /// `(syntax-rules <ellipsis> (<literal> ...) ...)`. Explicit ellipses
    /// match by `bound-identifier=?`; the default `...` matches by
    /// `free-identifier=?` (R6RS §11.19).
    pub explicit_ellipsis: bool,
    pub literals: Vec<Sym>,
    pub rules: Vec<(Value, Value)>,
    pub def_env: Rc<Env>,
    /// R6RS procedure transformer (`(define-syntax name (lambda (stx) ...))`):
    /// when set, `rules` is empty and expansion applies this procedure to the
    /// macro use as a syntax object.
    pub procedure: Option<Value>,
    /// A variable transformer (created by `make-variable-transformer`) is
    /// additionally applied to `(set! id val)` forms.
    pub variable: bool,
    /// `_` 的 intern 缓存：匹配热路径上不再每次哈希字符串。
    underscore: Sym,
}

#[derive(Clone)]
pub enum MatchTree {
    One(Value),
    /// 每层 ellipsis 套一层；子节点用 Rc 共享，expand_ell 按索引投影时
    /// 只复制指针，避免每轮迭代深拷贝整棵 Match 树。
    Many(Vec<Rc<MatchTree>>),
}

type Bindings = HashMap<Sym, Rc<MatchTree>>;
/// Public alias for pattern-variable bindings (used by `syntax-case`).
pub type MatchBindings = HashMap<Sym, Rc<MatchTree>>;

/// 模式匹配的只读上下文：使用处环境 + 生效的 ellipsis 标识符。
struct MatchCtx<'a> {
    use_env: &'a Rc<Env>,
    ell: Option<Sym>,
}

pub fn parse_transformer(spec: &Value, def_env: &Rc<Env>) -> Result<Rc<Transformer>, EvalError> {
    let items =
        crate::value::proper_list(spec).ok_or_else(|| "syntax-rules: malformed".to_string())?;
    if items.len() < 2 {
        return Err("syntax-rules: malformed".into());
    }
    // items[0] is `syntax-rules` (possibly renamed); optional custom ellipsis
    let mut idx = 1;
    let mut ellipsis = intern("...");
    let mut explicit_ellipsis = false;
    if let Value::Symbol(s) = &items[1] {
        ellipsis = *s;
        explicit_ellipsis = true;
        idx = 2;
        // SRFI-149/larceny: an explicitly specified ellipsis identifier must
        // not be bound in the definition environment (report §11.19 only
        // defines the default `...`, which merely loses its meaning when
        // shadowed).
        if !matches!(resolve(def_env, ellipsis), Meaning::Unbound) {
            return Err(crate::error::tag(
                ErrorKind::Syntax,
                format!(
                    "syntax-rules: ellipsis identifier `{}` is bound",
                    crate::value::sym_str(ellipsis)
                ),
            ));
        }
    }
    if items.len() < idx + 1 {
        return Err("syntax-rules: missing literals".into());
    }
    let lit_list = crate::value::proper_list(&items[idx])
        .ok_or_else(|| "syntax-rules: bad literals".to_string())?;
    let underscore = intern("_");
    let default_ell_active =
        !explicit_ellipsis && matches!(resolve(def_env, ellipsis), Meaning::Unbound);
    let mut literals = Vec::new();
    for l in lit_list {
        match l {
            Value::Symbol(s) => {
                let is_ell = if explicit_ellipsis {
                    s == ellipsis
                } else {
                    default_ell_active
                        && matches!(resolve(def_env, s), Meaning::Unbound)
                        && root_sym(s) == ellipsis
                };
                if is_ell {
                    return Err("syntax-rules: ellipsis cannot be a literal".into());
                }
                if s == underscore {
                    return Err("syntax-rules: _ cannot be a literal".into());
                }
                literals.push(s);
            }
            _ => return Err("syntax-rules: literal must be identifier".into()),
        }
    }
    let mut rules = Vec::new();
    for r in &items[idx + 1..] {
        let rule =
            crate::value::proper_list(r).ok_or_else(|| "syntax-rules: bad rule".to_string())?;
        if rule.len() != 2 {
            return Err("syntax-rules: rule must be (pattern template)".into());
        }
        rules.push((rule[0].clone(), rule[1].clone()));
    }
    let t = Rc::new(Transformer {
        ellipsis,
        explicit_ellipsis,
        literals,
        rules,
        def_env: def_env.clone(),
        procedure: None,
        variable: false,
        underscore,
    });
    // 定义期校验每条 pattern，非法 pattern 在此明确报错
    for (pat, _) in &t.rules {
        t.validate_rule_pattern(pat)?;
    }
    Ok(t)
}

fn split_list(v: &Value) -> (Vec<Value>, Value) {
    match list_to_vec(v) {
        Some((items, rest)) => (items, rest),
        None => (Vec::new(), v.clone()),
    }
}

/// Unwrap (nested) syntax objects down to the datum: pattern matching treats a
/// syntax object as its datum.
fn unwrap_syntax(v: &Value) -> &Value {
    match v {
        Value::Syntax(s) => unwrap_syntax(&s.datum),
        other => other,
    }
}

/// 沿 rename 链回退到根符号。宏生成宏时，内层 syntax-rules 的 aux
/// literal 是外层宏模板引入的标识符，已被卫生重命名；两个都未绑定的
/// 标识符要回到各自的原名再比较（上限同 env.rs 的 MAX_RENAME_CHAIN）。
fn root_sym(s: Sym) -> Sym {
    let mut cur = s;
    for _ in 0..1000 {
        match get_rename(cur) {
            Some((orig, _)) => cur = orig,
            None => break,
        }
    }
    cur
}

/// 字面量按 free-identifier=? 比较；两侧都未绑定时先各自沿 rename 链
/// 回退到根符号再比 id——否则宏生成宏时，模板引入的 aux literal（已被
/// 外层宏重命名）永远匹配不上使用处的原始符号。
fn literal_eq(s1: Sym, env1: &Rc<Env>, s2: Sym, env2: &Rc<Env>) -> bool {
    if matches!(resolve(env1, s1), Meaning::Unbound)
        && matches!(resolve(env2, s2), Meaning::Unbound)
    {
        return root_sym(s1) == root_sym(s2);
    }
    free_id_eq(s1, env1, s2, env2)
}

impl Transformer {
    /// Decide whether the ellipsis identifier is effective at the use site.
    /// If the user has locally rebound it, it loses its special meaning.
    fn effective_ellipsis(&self, use_env: &Rc<Env>) -> Option<Sym> {
        if self.explicit_ellipsis {
            return Some(self.ellipsis);
        }
        match (
            resolve(&self.def_env, self.ellipsis),
            resolve(use_env, self.ellipsis),
        ) {
            (Meaning::Var(_) | Meaning::Macro(_), _) | (_, Meaning::Var(_) | Meaning::Macro(_)) => {
                None
            }
            _ => Some(self.ellipsis),
        }
    }

    /// Check whether `s` denotes this transformer's ellipsis under `ell`.
    /// Explicit ellipses match by symbol identity (`bound-identifier=?`);
    /// the default `...` matches any unbound identifier whose root name is
    /// `...` (`free-identifier=?`, R6RS §11.19).
    fn is_ellipsis(&self, s: Sym, ell: Option<Sym>) -> bool {
        let Some(e) = ell else {
            return false;
        };
        if self.explicit_ellipsis {
            s == e
        } else {
            matches!(resolve(&self.def_env, s), Meaning::Unbound) && root_sym(s) == e
        }
    }

    fn match_pat(&self, pat: &Value, form: &Value, b: &mut Bindings, ctx: &MatchCtx) -> bool {
        // `syntax-case` matches a syntax object as its datum: unwrap it for
        // structural/literal patterns, but keep the syntax object itself when
        // binding a pattern variable so its lexical context survives.
        let form = match pat {
            Value::Symbol(s) if !self.literals.contains(s) => form,
            _ => unwrap_syntax(form),
        };
        match pat {
            Value::Symbol(s) => {
                if *s == self.underscore {
                    return true;
                }
                if self.literals.contains(s) {
                    if let Value::Symbol(fs) = form {
                        return literal_eq(*s, &self.def_env, *fs, ctx.use_env);
                    }
                    return false;
                }
                b.insert(*s, Rc::new(MatchTree::One(form.clone())));
                true
            }
            Value::Nil => matches!(form, Value::Nil),
            Value::Vector(pv) => {
                let pv = pv.borrow().clone();
                let fv = match form {
                    Value::Vector(fv) => fv.borrow().clone(),
                    _ => return false,
                };
                self.match_seq(&pv, &fv, &Value::Nil, &Value::Nil, b, ctx)
            }
            Value::Pair(_) => {
                let (pats, rest_pat) = split_list(pat);
                let (forms, rest_form) = match list_to_vec(form) {
                    Some(x) => x,
                    None => return false,
                };
                self.match_seq(&pats, &forms, &rest_pat, &rest_form, b, ctx)
            }
            // datum 模式按 equal? 比较（R5RS 4.3.2），字符串等才能匹配
            _ => scm_equal(pat, form),
        }
    }

    /// Match a sequence of subpatterns against a sequence of forms, then
    /// rest_pat against rest_form. Handles one ellipsis at this level.
    fn match_seq(
        &self,
        pats: &[Value],
        forms: &[Value],
        rest_pat: &Value,
        rest_form: &Value,
        b: &mut Bindings,
        ctx: &MatchCtx,
    ) -> bool {
        // find first top-level ellipsis: pats[i+1] is ellipsis
        let ell = ctx.ell;
        let ell_pos = (0..pats.len().saturating_sub(1))
            .find(|&i| matches!(&pats[i + 1], Value::Symbol(s) if self.is_ellipsis(*s, ell)));
        if let Some(pos) = ell_pos {
            let after = &pats[pos + 2..];
            // 同层第二个 ellipsis 在 parse_transformer 已被拒绝，这里至多一个
            if forms.len() < pos + after.len() {
                return false;
            }
            let n_rep = forms.len() - pos - after.len();
            for i in 0..pos {
                if !self.match_pat(&pats[i], &forms[i], b, ctx) {
                    return false;
                }
            }
            let mut reps: Vec<Bindings> = Vec::with_capacity(n_rep);
            for i in 0..n_rep {
                let mut bi = Bindings::new();
                if !self.match_pat(&pats[pos], &forms[pos + i], &mut bi, ctx) {
                    return false;
                }
                reps.push(bi);
            }
            // merge repeated bindings into Many; seed with the subpattern's
            // own pattern variables so that zero repetitions still bind them
            // (to empty sequences)
            let mut keys: Vec<Sym> = Vec::new();
            self.collect_pat_vars(&pats[pos], ell, &mut keys);
            for bi in &reps {
                for k in bi.keys() {
                    if !keys.contains(k) {
                        keys.push(*k);
                    }
                }
            }
            for k in keys {
                let collected: Vec<Rc<MatchTree>> = reps
                    .iter()
                    .map(|bi| {
                        // 同一子模式每次重复绑定同一组模式变量（匹配过程对
                        // 给定 pattern 是确定性的），缺 key 只会是内部不变量
                        // 被破坏，必须显式暴露而不是静默填占位值。
                        bi.get(&k)
                            .cloned()
                            .expect("match_seq: every repetition binds the same pattern variables")
                    })
                    .collect();
                b.insert(k, Rc::new(MatchTree::Many(collected)));
            }
            for (j, ap) in after.iter().enumerate() {
                if !self.match_pat(ap, &forms[pos + n_rep + j], b, ctx) {
                    return false;
                }
            }
            self.match_pat(rest_pat, rest_form, b, ctx)
        } else {
            // A proper pattern requires exactly as many forms; a dotted
            // pattern binds the remaining forms (plus the improper tail) to
            // the rest pattern.
            if forms.len() < pats.len() {
                return false;
            }
            if rest_pat.is_nil() && forms.len() != pats.len() {
                return false;
            }
            for (p, f) in pats.iter().zip(forms.iter()) {
                if !self.match_pat(p, f, b, ctx) {
                    return false;
                }
            }
            let mut tail = rest_form.clone();
            for f in forms[pats.len()..].iter().rev() {
                tail = cons(f.clone(), tail);
            }
            self.match_pat(rest_pat, &tail, b, ctx)
        }
    }

    fn match_rule(&self, pat: &Value, form: &Value, b: &mut Bindings, ctx: &MatchCtx) -> bool {
        // first element of the pattern matches the keyword position: anything
        if let (Value::Pair(pp), Value::Pair(fp)) = (pat, form) {
            let (pc, fc) = {
                let (pb, fb) = (pp.borrow(), fp.borrow());
                (pb.1.clone(), fb.1.clone())
            };
            self.match_pat(&pc, &fc, b, ctx)
        } else {
            false
        }
    }

    /// Collect the pattern variables occurring in a (sub)pattern: symbols
    /// that are neither literals, `_`, nor the ellipsis.
    fn collect_pat_vars(&self, pat: &Value, ell: Option<Sym>, out: &mut Vec<Sym>) {
        match pat {
            Value::Symbol(s) => {
                if *s != self.underscore
                    && !self.literals.contains(s)
                    && !self.is_ellipsis(*s, ell)
                    && !out.contains(s)
                {
                    out.push(*s);
                }
            }
            Value::Pair(_) => {
                let (items, rest) = split_list(pat);
                for it in items {
                    self.collect_pat_vars(&it, ell, out);
                }
                self.collect_pat_vars(&rest, ell, out);
            }
            Value::Vector(v) => {
                for it in v.borrow().iter() {
                    self.collect_pat_vars(it, ell, out);
                }
            }
            _ => {}
        }
    }

    /// 定义期校验一条 rule 的 pattern：顶层必须是 (keyword sub ...)，
    /// 逐层检查 ellipsis 用法，并收集模式变量查重（R5RS 规定重复模式
    /// 变量为 error）。
    fn validate_rule_pattern(&self, pat: &Value) -> Result<(), EvalError> {
        if !matches!(pat, Value::Pair(_)) {
            return Err("syntax-rules: pattern must be a list".into());
        }
        let (items, rest) = split_list(pat);
        let mut vars = HashSet::new();
        let def_ell = self.effective_ellipsis(&self.def_env);
        // items[0] 是关键字位，匹配时被忽略，不参与校验
        self.validate_seq(&items[1..], &rest, def_ell, &mut vars)
    }

    fn validate_seq(
        &self,
        items: &[Value],
        rest: &Value,
        ell: Option<Sym>,
        vars: &mut HashSet<Sym>,
    ) -> Result<(), EvalError> {
        let mut seen_ellipsis = false;
        for (i, it) in items.iter().enumerate() {
            if matches!(it, Value::Symbol(s) if self.is_ellipsis(*s, ell)) {
                if i == 0 {
                    return Err("syntax-rules: ellipsis must follow a sub-pattern".into());
                }
                if seen_ellipsis {
                    return Err("syntax-rules: multiple ellipses at the same pattern level".into());
                }
                seen_ellipsis = true;
                continue;
            }
            self.validate_pat(it, ell, vars)?;
        }
        self.validate_pat(rest, ell, vars)
    }

    fn validate_pat(
        &self,
        pat: &Value,
        ell: Option<Sym>,
        vars: &mut HashSet<Sym>,
    ) -> Result<(), EvalError> {
        match pat {
            Value::Symbol(s) => {
                // `_` 与字面量不是模式变量，可以重复出现
                if *s == self.underscore || self.literals.contains(s) {
                    return Ok(());
                }
                if self.is_ellipsis(*s, ell) {
                    return Err("syntax-rules: stray ellipsis in pattern".into());
                }
                if !vars.insert(*s) {
                    return Err(format!(
                        "syntax-rules: duplicate pattern variable {}",
                        sym_str(*s)
                    )
                    .into());
                }
                Ok(())
            }
            Value::Nil => Ok(()),
            Value::Pair(_) => {
                let (items, rest) = split_list(pat);
                self.validate_seq(&items, &rest, ell, vars)
            }
            Value::Vector(v) => {
                let items = v.borrow().clone();
                self.validate_seq(&items, &Value::Nil, ell, vars)
            }
            _ => Ok(()), // datum 模式
        }
    }
}

struct Expander<'a> {
    t: &'a Transformer,
    ell: Option<Sym>,
    renames: HashMap<Sym, Sym>,
}

impl<'a> Expander<'a> {
    fn rename(&mut self, s: Sym) -> Sym {
        if let Some(f) = self.renames.get(&s) {
            return *f;
        }
        let fresh = rename_sym(s, &self.t.def_env);
        self.renames.insert(s, fresh);
        fresh
    }

    fn expand_tmpl(
        &mut self,
        tmpl: &Value,
        b: &Bindings,
        escape: bool,
    ) -> Result<Value, EvalError> {
        match tmpl {
            Value::Symbol(s) => {
                if let Some(m) = b.get(s) {
                    return match m.as_ref() {
                        MatchTree::One(v) => Ok(v.clone()),
                        MatchTree::Many(_) => Err(format!(
                            "syntax-rules: missing ellipsis for {}",
                            sym_str(*s)
                        )
                        .into()),
                    };
                }
                if self.t.is_ellipsis(*s, self.ell) {
                    if escape {
                        // literal ellipsis produced by (... ...)
                        return Ok(tmpl.clone());
                    }
                    return Err("syntax-rules: stray ellipsis in template".into());
                }
                Ok(Value::Symbol(self.rename(*s)))
            }
            Value::Pair(_) => {
                let (items, rest) = split_list(tmpl);
                // (... <template>) escape
                if !escape {
                    if let Some(Value::Symbol(s0)) = items.first() {
                        if self.t.is_ellipsis(*s0, self.ell) && items.len() == 2 && rest.is_nil() {
                            return self.expand_tmpl(&items[1], b, true);
                        }
                    }
                }
                let mut out: Vec<Value> = Vec::new();
                let mut i = 0;
                while i < items.len() {
                    // count ellipses following items[i]
                    let mut k = 0;
                    if !escape {
                        while i + 1 + k < items.len() {
                            if matches!(&items[i + 1 + k], Value::Symbol(s) if self.t.is_ellipsis(*s, self.ell))
                            {
                                k += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    if k > 0 {
                        let expanded = self.expand_ell(&items[i], b, k)?;
                        out.extend(expanded);
                        i += 1 + k;
                    } else {
                        out.push(self.expand_tmpl(&items[i], b, escape)?);
                        i += 1;
                    }
                }
                let rest_out = if rest.is_nil() {
                    Value::Nil
                } else {
                    self.expand_tmpl(&rest, b, escape)?
                };
                let mut result = rest_out;
                for x in out.into_iter().rev() {
                    result = cons(x, result);
                }
                Ok(result)
            }
            Value::Vector(items) => {
                let as_list = crate::value::list_from_vec(items.borrow().clone());
                let expanded = self.expand_tmpl(&as_list, b, escape)?;
                let v = crate::value::proper_list(&expanded)
                    .ok_or_else(|| "syntax-rules: bad vector template".to_string())?;
                Ok(Value::Vector(Rc::new(crate::value::VectorObj::new(v))))
            }
            other => Ok(other.clone()),
        }
    }

    /// Expand `item` under k ellipses, producing a flat list of expansions.
    fn expand_ell(
        &mut self,
        item: &Value,
        b: &Bindings,
        k: usize,
    ) -> Result<Vec<Value>, EvalError> {
        // Pattern variables of `item` that are `Many` at this level, together
        // with the number of ellipses applied to each *within* the item. The
        // variables this ellipsis advances are those with the greatest
        // remaining nesting depth after that internal use: in
        // `([Var ... Var2 ...]) ...` the outer ellipsis advances `Var2`
        // (depth 2, one level consumed inside) while `Var` (depth 1) is left
        // to its inner `...`.
        let mut infos: Vec<(Sym, usize)> = Vec::new();
        collect_ell_infos(self.t, item, b, self.ell, 0, &mut infos);
        let effective = |(var, internal): &(Sym, usize)| -> usize {
            tree_depth(b.get(var).unwrap()).saturating_sub(*internal)
        };
        if infos.is_empty() {
            return Err(format!(
                "syntax-rules: too many ellipsis (no repeatable var in {})",
                write_to_string(item)
            )
            .into());
        }
        let max_eff = infos.iter().map(effective).max().unwrap_or(0);
        let vars: Vec<Sym> = infos
            .iter()
            .filter(|i| effective(i) == max_eff)
            .map(|(v, _)| *v)
            .collect();
        let n = match b.get(&vars[0]).map(|m| m.as_ref()) {
            Some(MatchTree::Many(v)) => v.len(),
            _ => 0,
        };
        // 参与本层迭代的只有该模板项实际使用的 ellipsis 变量；要求它们
        // 长度一致（R5RS 要求同一层 ellipsis 的各变量等长）。作用域里
        // 其它的绑定（比如长度不同的另一组模式变量）原样透传，不参与
        // 本层下降——否则会对无关绑定按索引取值而误报长度不匹配。
        for var in &vars {
            if let Some(MatchTree::Many(v)) = b.get(var).map(|m| m.as_ref()) {
                if v.len() != n {
                    return Err("syntax-rules: ellipsis length mismatch".to_string().into());
                }
            }
        }
        let mut out = Vec::new();
        for i in 0..n {
            // 绑定表值是 Rc<Match>，这里每轮只复制指针（O(1)），不再
            // 深拷贝整棵 Match 树；本轮变量是否参与用 HashSet 查询。
            let mut sub: Bindings = Bindings::with_capacity(b.len());
            for (key, m) in b {
                let nm = if vars.contains(key) {
                    match m.as_ref() {
                        MatchTree::Many(v) => v
                            .get(i)
                            .cloned()
                            .ok_or_else(|| "syntax-rules: ellipsis length mismatch".to_string())?,
                        _ => Rc::clone(m),
                    }
                } else {
                    Rc::clone(m)
                };
                sub.insert(*key, nm);
            }
            if k == 1 {
                out.push(self.expand_tmpl(item, &sub, false)?);
            } else {
                out.extend(self.expand_ell(item, &sub, k - 1)?);
            }
        }
        Ok(out)
    }
}

/// Collect the `Many`-bound pattern variables occurring in `v` together with
/// the number of ellipses that apply to each *within* `v` (from enclosing
/// `(subtemplate ...)` groups). `acc` carries the count from the ancestors.
fn collect_ell_infos(
    t: &Transformer,
    v: &Value,
    b: &Bindings,
    ell: Option<Sym>,
    acc: usize,
    out: &mut Vec<(Sym, usize)>,
) {
    let record = |s: Sym, n: usize, out: &mut Vec<(Sym, usize)>| {
        if !matches!(b.get(&s).map(|m| m.as_ref()), Some(MatchTree::Many(_))) {
            return;
        }
        match out.iter_mut().find(|(x, _)| *x == s) {
            Some(e) if n > e.1 => e.1 = n,
            Some(_) => {}
            None => out.push((s, n)),
        }
    };
    match v {
        Value::Symbol(s) => record(*s, acc, out),
        Value::Pair(_) => {
            let (items, rest) = split_list(v);
            let mut i = 0;
            while i < items.len() {
                let mut j = 0;
                while i + 1 + j < items.len()
                    && matches!(&items[i + 1 + j], Value::Symbol(s) if t.is_ellipsis(*s, ell))
                {
                    j += 1;
                }
                collect_ell_infos(t, &items[i], b, ell, acc + j, out);
                i += 1 + j;
            }
            collect_ell_infos(t, &rest, b, ell, acc, out);
        }
        Value::Vector(items) => {
            let as_list = crate::value::list_from_vec(items.borrow().clone());
            collect_ell_infos(t, &as_list, b, ell, acc, out);
        }
        _ => {}
    }
}

/// Number of nested `Many` levels in a binding tree at the current level.
fn tree_depth(tree: &MatchTree) -> usize {
    match tree {
        MatchTree::One(_) => 0,
        MatchTree::Many(v) => 1 + v.first().map(|t| tree_depth(t)).unwrap_or(0),
    }
}

pub fn expand(t: &Rc<Transformer>, form: &Value, use_env: &Rc<Env>) -> Result<Value, EvalError> {
    let ell = t.effective_ellipsis(use_env);
    let ctx = MatchCtx { use_env, ell };
    for (pat, tmpl) in &t.rules {
        let mut b = Bindings::new();
        if t.match_rule(pat, form, &mut b, &ctx) {
            let mut ex = Expander {
                t,
                ell,
                renames: HashMap::new(),
            };
            return ex.expand_tmpl(tmpl, &b, false);
        }
    }
    Err(format!(
        "syntax-rules: no matching clause for {}",
        write_to_string(form)
    )
    .into())
}

/// Build a procedure transformer (R6RS `(define-syntax name <expression>)`
/// where the expression evaluates to a procedure). Expansion applies the
/// procedure to the macro use wrapped as a syntax object.
pub fn procedure_transformer(proc: Value, def_env: &Rc<Env>, variable: bool) -> Rc<Transformer> {
    Rc::new(Transformer {
        ellipsis: intern("..."),
        explicit_ellipsis: false,
        literals: Vec::new(),
        rules: Vec::new(),
        def_env: def_env.clone(),
        procedure: Some(proc),
        variable,
        underscore: intern("_"),
    })
}

/// Match a `syntax-case` pattern against a whole datum (the pattern's first
/// element is *not* treated as a keyword position, unlike `syntax-rules`
/// rules). Returns the pattern-variable bindings on success.
pub fn match_pattern(
    pat: &Value,
    form: &Value,
    literals: &[Sym],
    def_env: &Rc<Env>,
    use_env: &Rc<Env>,
) -> Option<MatchBindings> {
    let t = Transformer {
        ellipsis: intern("..."),
        explicit_ellipsis: false,
        literals: literals.to_vec(),
        rules: Vec::new(),
        def_env: def_env.clone(),
        procedure: None,
        variable: false,
        underscore: intern("_"),
    };
    let ctx = MatchCtx {
        use_env,
        ell: Some(t.ellipsis),
    };
    let mut b = Bindings::new();
    if t.match_pat(pat, form, &mut b, &ctx) {
        Some(b)
    } else {
        None
    }
}
