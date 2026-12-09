use std::ptr::NonNull;

use hir_lower::{CallBackKind, HirInterner, RandomKind};
use llvm_sys::target::{LLVMABISizeOfType, LLVMTargetDataRef};
use mir::{Function, InstructionData};
use mir_llvm::{Builder, CallbackFun, CodegenCx, InlineCallbackBuilder, UNNAMED};

use crate::metadata::osdi_random::*;

pub(crate) fn uses_callbacks(func: &Function, intern: &HirInterner) -> bool {
    for block in func.layout.blocks() {
        for inst in func.layout.block_insts(block) {
            if let InstructionData::Call { func_ref, .. } = func.dfg.insts[inst] {
                if matches!(intern.callbacks[func_ref], CallBackKind::Random(_)) {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn bridge<'ll>(
    cx: &CodegenCx<'_, 'll>,
    kind: RandomKind,
) -> (&'ll llvm_sys::LLVMValue, &'ll llvm_sys::LLVMType) {
    let mut args = vec![cx.ty_ptr(), cx.ty_int()];
    args.extend(std::iter::repeat(cx.ty_double()).take(kind.num_distribution_args() as usize));
    args.extend([cx.ty_int(), cx.ty_ptr()]);
    let ty = cx.ty_func(&args, cx.ty_ptr());
    let fun = cx.get_func_by_name(kind.name()).expect("random stdlib bridge is missing");
    (fun, ty)
}

struct RandomCallback(RandomKind);

impl<'ll> InlineCallbackBuilder<'ll> for RandomCallback {
    fn build_inline(
        &self,
        builder: &Builder<'_, '_, 'll>,
        state: &Box<[&'ll llvm_sys::LLVMValue]>,
        args: &[&'ll llvm_sys::LLVMValue],
    ) -> &'ll llvm_sys::LLVMValue {
        use llvm_sys::core::*;
        let cx = builder.cx;
        let (fun, ty) = bridge(cx, self.0);
        let operands: Vec<_> =
            [state[0]].into_iter().chain(args.iter().copied()).chain([state[1]]).collect();
        unsafe {
            let message = builder.call(ty, fun, &operands);
            let ok = builder.is_null_ptr(message);
            let failed = LLVMAppendBasicBlockInContext(
                NonNull::from(cx.llcx).as_ptr(),
                NonNull::from(builder.fun).as_ptr(),
                UNNAMED,
            );
            let success = LLVMAppendBasicBlockInContext(
                NonNull::from(cx.llcx).as_ptr(),
                NonNull::from(builder.fun).as_ptr(),
                UNNAMED,
            );
            let llbuilder = builder.llbuilder as *const _ as *mut _;
            LLVMBuildCondBr(llbuilder, NonNull::from(ok).as_ptr(), success, failed);
            LLVMPositionBuilderAtEnd(llbuilder, failed);
            let error = cx.get_func_by_name("rdist_error").expect("random error helper is missing");
            let ty = cx.ty_func(&[cx.ty_ptr(); 3], cx.ty_void());
            builder.call(ty, error, &[state[2], state[3], message]);
            let flags = builder.load(cx.ty_int(), state[3]);
            builder.store(builder.ret_store_ptr.get().expect("setup result flags"), flags);
            LLVMBuildRetVoid(llbuilder);
            LLVMPositionBuilderAtEnd(llbuilder, success);
            // The adapter writes the sample only on success.
            builder.load(cx.ty_double(), state[1])
        }
    }

    fn return_type(
        &self,
        builder: &Builder<'_, '_, 'll>,
        _state: &Box<[&'ll llvm_sys::LLVMValue]>,
    ) -> &'ll llvm_sys::LLVMType {
        builder.cx.ty_double()
    }
}

pub(crate) fn setup_callback<'ll>(
    builder: &Builder<'_, '_, 'll>,
    kind: RandomKind,
    handle: &'ll llvm_sys::LLVMValue,
    flags: &'ll llvm_sys::LLVMValue,
) -> CallbackFun<'ll> {
    let cx = builder.cx;
    let table = cx.get_declared_value("OSDI_RANDOM_TABLE").unwrap_or_else(|| {
        let data =
            unsafe { llvm_sys::target::LLVMGetModuleDataLayout(NonNull::from(cx.llmod).as_ptr()) };
        let tys = OsdiTys::new(cx, data);
        cx.define_global("OSDI_RANDOM_TABLE", tys.osdi_random_table).unwrap()
    });
    let sample = unsafe { builder.alloca(cx.ty_double()) };
    CallbackFun::Inline {
        builder: Box::new(RandomCallback(kind)),
        state: vec![table, sample, handle, flags].into_boxed_slice(),
    }
}

pub(crate) fn export_callbacks(cx: &CodegenCx<'_, '_>, data: LLVMTargetDataRef, uses_random: bool) {
    if !uses_random {
        return;
    }
    let tys = OsdiTys::new(cx, data);
    let null = cx.const_null_ptr();
    let table = cx.const_struct(tys.osdi_random_table, &[null; 7]);
    // Only the shared metadata object defines storage. Setup objects reference
    // that same table, so multi-device libraries have one load-time binding.
    cx.export_val("OSDI_RANDOM_TABLE", tys.osdi_random_table, table, false);
    let size = unsafe { LLVMABISizeOfType(data, NonNull::from(tys.osdi_random_table).as_ptr()) };
    let size = u32::try_from(size).expect("random table size fits u32");
    cx.export_val("OSDI_RANDOM_TABLE_SIZE", cx.ty_int(), cx.const_unsigned_int(size), true);
}
