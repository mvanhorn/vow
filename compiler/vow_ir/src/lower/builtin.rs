//! Calls into the standard library that have no Vow body: the private `__`
//! intrinsics of the prelude, and built-in methods not yet written in Vow.

use vow_types::ty::Ty;

use super::body::FnCx;
use super::Subst;
use crate::ir::*;

const HASH_SEED: i128 = 2_166_136_261;

/// The intrinsic a private prelude function stands for, and which of its
/// arguments it only borrows.
pub(super) fn intrinsic_of(name: &str) -> Option<(Intrinsic, &'static [usize])> {
    use Intrinsic::*;
    Some(match name {
        "__str_len" => (StrLen, &[0]),
        "__str_byte" => (StrByte, &[0]),
        "__str_hash_from" => (StrHash, &[0]),
        "__str_slice" => (StrSlice, &[0]),
        "__str_eq" => (StrEq, &[0, 1]),
        "__str_cmp" => (StrCmp, &[0, 1]),
        "__str_from_bytes" => (StrFromBytes, &[]),
        "__str_bytes" => (StrBytes, &[0]),
        "__str_case" => (StrCase, &[0]),
        "__str_class" => (StrClass, &[0]),
        "__sb_new" => (SbNew, &[]),
        "__sb_push_str" => (SbPushStr, &[1]),
        "__sb_push_byte" => (SbPushByte, &[]),
        "__sb_push_int" => (SbPushInt, &[]),
        "__sb_len" => (SbLen, &[0]),
        "__sb_finish" => (SbFinish, &[]),
        "__list_new" => (ListNew, &[]),
        "__list_len" => (ListLen, &[0]),
        "__list_get" => (ListGet, &[0]),
        "__list_set" => (ListSet, &[]),
        "__list_push" => (ListPush, &[]),
        "__list_pop" => (ListPop, &[]),
        "__list_slice" => (ListSlice, &[0]),
        "__list_insert" => (ListInsert, &[]),
        "__list_remove" => (ListRemove, &[]),
        "__list_truncate" => (ListTruncate, &[]),
        "__list_swap" => (ListSwap, &[]),
        "__int_to_str" => (IntToStr, &[]),
        "__float_bits" => (FloatBits, &[]),
        "__float_to_str" => (FloatToStr, &[]),
        "__float_fixed" => (FloatFixed, &[]),
        "__str_to_float" => (StrToFloat, &[0]),
        "__str_is_float" => (StrIsFloat, &[0]),
        "__convert" => (Convert, &[]),
        "__wrap" => (Wrap, &[]),
        "__write_bytes" => (WriteBytes, &[1]),
        "__write" => (Write, &[1]),
        "__read_stdin_line" => (ReadStdinLine, &[]),
        "__read_stdin" => (ReadStdin, &[]),
        "__env_arg_count" => (EnvArgCount, &[]),
        "__env_arg" => (EnvArg, &[]),
        "__fs_text" => (FsText, &[1, 2]),
        "__fs_bytes" => (FsBytes, &[1, 2]),
        "__panic" => (Panic, &[]),
        "__exit" => (Exit, &[]),
        "__live_cells" => (LiveCells, &[]),
        "__sqrt" => (FloatMath(FloatFn::Sqrt), &[]),
        "__floor" => (FloatMath(FloatFn::Floor), &[]),
        "__ceil" => (FloatMath(FloatFn::Ceil), &[]),
        "__round" => (FloatMath(FloatFn::Round), &[]),
        "__trunc" => (FloatMath(FloatFn::Trunc), &[]),
        "__fabs" => (FloatMath(FloatFn::Abs), &[]),
        "__exp" => (FloatMath(FloatFn::Exp), &[]),
        "__ln" => (FloatMath(FloatFn::Ln), &[]),
        "__log10" => (FloatMath(FloatFn::Log10), &[]),
        "__log2" => (FloatMath(FloatFn::Log2), &[]),
        "__sin" => (FloatMath(FloatFn::Sin), &[]),
        "__cos" => (FloatMath(FloatFn::Cos), &[]),
        "__tan" => (FloatMath(FloatFn::Tan), &[]),
        "__asin" => (FloatMath(FloatFn::Asin), &[]),
        "__acos" => (FloatMath(FloatFn::Acos), &[]),
        "__atan" => (FloatMath(FloatFn::Atan), &[]),
        "__pow" => (FloatMath(FloatFn::Pow), &[]),
        "__atan2" => (FloatMath(FloatFn::Atan2), &[]),
        _ => return None,
    })
}

impl FnCx<'_, '_> {
    /// A call of a private `__` prelude function.
    pub fn intrinsic(
        &mut self,
        name: &str,
        gargs: &[Ty],
        avs: Vec<Arg>,
        ty: TyId,
        loc: u32,
    ) -> Operand {
        // Identity conversions between a built-in type and its private
        // representation: `__map_in`, `__set_out` and the like.
        if name.ends_with("_in") || name.ends_with("_out") {
            if let Some(Arg::Val(v)) = avs.into_iter().next() {
                return v;
            }
            return self.unit_const();
        }
        let map_helper = match name {
            "__map_insert_entry" | "__set_insert_entry" => Some("__map_insert"),
            "__map_update_entry" => Some("__map_update"),
            _ => None,
        };
        if let Some(helper) = map_helper {
            // Map and Set already have the helper's __Map representation.
            // Pass the caller's place through so a unique table stays unique.
            let Some(item) = self.l.prelude_item(helper) else {
                self.l.error(format!("missing prelude helper {helper}"));
                return self.unit_const();
            };
            let mut args = avs;
            let mut types = gargs.to_vec();
            if name == "__set_insert_entry" {
                args.push(Arg::Val(self.unit_const()));
                types.push(Ty::unit());
            }
            let f = self.l.func(item, Subst::default().with(item, &types));
            return self.call_fn(f, args, ty, loc);
        }
        if let Some(v) = self.generic_intrinsic(name, gargs, &avs, ty, loc) {
            return v;
        }
        if name == "__box_unique" {
            let unit = self.l.unit();
            return self.call_intr(Intrinsic::BoxUnique, avs, unit, loc);
        }
        let Some((i, borrowed)) = intrinsic_of(name) else {
            self.l.error(format!("unknown intrinsic `{name}`"));
            return self.unit_const();
        };
        let avs = avs
            .into_iter()
            .enumerate()
            .map(|(k, a)| match a {
                Arg::Val(v) if borrowed.contains(&k) => Arg::Borrow(v),
                other => other,
            })
            .collect();
        if i == Intrinsic::Panic || i == Intrinsic::Exit {
            self.emit(StmtKind::Eval(Rvalue::Call(Callee::Intrinsic(i), avs)), loc);
            self.terminate(Terminator::Unreachable);
            return Operand::Const(Const::Unit, ty);
        }
        self.call_intr(i, avs, ty, loc)
    }

    /// A standard library method declared without a body.
    pub fn builtin_method(
        &mut self,
        name: &str,
        self_ty: Option<&Ty>,
        _avs: Vec<Arg>,
        _ty: TyId,
        _loc: u32,
    ) -> Operand {
        let on = match self_ty {
            Some(Ty::Named(h, _)) => vow_types::lower::info(self.l.db, *h)
                .map(|i| i.name)
                .unwrap_or_default(),
            _ => String::new(),
        };
        self.l.error(format!(
            "`{on}.{name}` from the standard library is not implemented yet"
        ));
        self.unit_const()
    }

    /// The generic intrinsics, resolved for the concrete type argument:
    /// equality, ordering, hashing and printing of any type, and the
    /// numeric operations the prelude writes once for every number type.
    fn generic_intrinsic(
        &mut self,
        name: &str,
        gargs: &[Ty],
        avs: &[Arg],
        ty: TyId,
        loc: u32,
    ) -> Option<Operand> {
        use vow_syntax::SyntaxKind::*;
        let t = gargs.first().cloned().unwrap_or(Ty::Error);
        let val = |k: usize| match avs.get(k) {
            Some(Arg::Val(v)) | Some(Arg::Borrow(v)) => Some(v.clone()),
            _ => None,
        };
        let bin = |cx: &mut Self, op| {
            let (a, b) = (val(0)?, val(1)?);
            Some(cx.binary_values(op, &t, a, b, loc))
        };
        match name {
            "__list_sort_integer" => {
                let kind = match &t {
                    Ty::Named(id, _) => self.l.b.int_kind(*id),
                    _ => None,
                };
                if let Some(k) = kind {
                    let unit = self.l.unit();
                    self.call_intr(Intrinsic::ListSortInteger(k), avs.to_vec(), unit, loc);
                }
                Some(Operand::Const(Const::Bool(kind.is_some()), ty))
            }
            "__eq" => Some(self.trait_eq(&t, val(0)?, val(1)?, loc)),
            "__add" => bin(self, PLUS),
            "__mul" => bin(self, STAR),
            "__cmp" => {
                let (a, b) = (val(0)?, val(1)?);
                Some(self.call_method_named(&t, "cmp", vec![Arg::Val(a), Arg::Val(b)], loc))
            }
            "__default" => Some(self.call_method_named(&t, "default", Vec::new(), loc)),
            "__zero" | "__one" => {
                let one = name == "__one";
                Some(match self.l.p.types.get(ty) {
                    Type::Float { .. } => {
                        Operand::Const(Const::Float(if one { 1.0 } else { 0.0 }), ty)
                    }
                    _ => Operand::Const(Const::Int(one as i128), ty),
                })
            }
            "__wrapping_add" | "__wrapping_sub" | "__wrapping_mul" => {
                let op = match name {
                    "__wrapping_add" => BinOp::WAdd,
                    "__wrapping_sub" => BinOp::WSub,
                    _ => BinOp::WMul,
                };
                let (a, b) = (val(0)?, val(1)?);
                Some(self.tmp(ty, Rvalue::BinOp(op, a, b), loc))
            }
            "__wrapping_shl" => {
                let (a, n) = (val(0)?, val(1)?);
                let it = self.l.int_ty();
                let m = self.tmp(
                    it,
                    Rvalue::BinOp(BinOp::And, n, Operand::Const(Const::Int(63), it)),
                    loc,
                );
                Some(self.tmp(ty, Rvalue::BinOp(BinOp::Shl, a, m), loc))
            }
            "__hash_seed" => Some(Operand::Const(Const::Int(HASH_SEED), ty)),
            "__hash" => {
                let x = val(0)?;
                if self.l.is_head(&t, self.l.b.str_) {
                    let seed = Operand::Const(Const::Int(HASH_SEED), ty);
                    return Some(self.call_intr(
                        Intrinsic::StrHash,
                        vec![Arg::Borrow(x), Arg::Val(seed)],
                        ty,
                        loc,
                    ));
                }
                let hasher = self.l.named_ty("Hasher")?;
                let ht = Ty::named(hasher, Vec::new());
                let htid = self.l.ty(&ht);
                let new = self.l.prelude_item("__new_hasher")?;
                let f = self.l.func(new, Subst::default());
                let h0 = self.call_fn(f, Vec::new(), htid, loc);
                let h = self.into_local(h0, htid);
                let unit = self.l.unit();
                if let Some(f) = self.method_func(&t, "hash") {
                    self.call_fn(f, vec![Arg::Val(x), Arg::Inout(Place::local(h))], unit, loc);
                }
                Some(self.call_method_named(&ht, "finish", vec![Arg::Val(Operand::Move(h))], loc))
            }
            "__push" => {
                let Some(Arg::Inout(sb)) = avs.first() else {
                    return None;
                };
                let x = val(1)?;
                let unit = self.l.unit();
                if let Some(f) = self.method_func(&t, "write_to") {
                    self.call_fn(f, vec![Arg::Val(x), Arg::Inout(sb.clone())], unit, loc);
                }
                Some(Operand::Const(Const::Unit, unit))
            }
            "__as_str" => {
                let x = val(0)?;
                if self.l.is_head(&t, self.l.b.str_) {
                    return Some(x);
                }
                let sbt = self.l.named_ty("StrBuilder")?;
                let sbt = self.l.ty(&Ty::named(sbt, Vec::new()));
                let it = self.l.int_ty();
                let sb0 = self.call_intr(
                    Intrinsic::SbNew,
                    vec![Arg::Val(Operand::Const(Const::Int(16), it))],
                    sbt,
                    loc,
                );
                let sb = self.into_local(sb0, sbt);
                self.write_value(&t, x, sb, true, loc);
                let st = self.l.str_ty();
                Some(self.call_intr(
                    Intrinsic::SbFinish,
                    vec![Arg::Val(Operand::Move(sb))],
                    st,
                    loc,
                ))
            }
            "__try_convert" => {
                let x = val(0)?;
                let opt = self.l.b.option?;
                let ot = self.l.ty(&Ty::named(opt, vec![t.clone()]));
                let some = self.tmp(ot, Rvalue::Variant(1, vec![x]), loc);
                Some(self.narrow_option(some, ot, ty, loc))
            }
            _ => None,
        }
    }
}
