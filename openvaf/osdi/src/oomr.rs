use std::ptr::NonNull;

use hir::{CompilationDB, Parameter};
use llvm_sys::core::{
    LLVMAddAlias2, LLVMAppendBasicBlockInContext, LLVMBuildICmp, LLVMBuildRet, LLVMBuildSelect,
    LLVMCreateBuilderInContext, LLVMDisposeBuilder, LLVMGetParam, LLVMPositionBuilderAtEnd,
    LLVMSetDLLStorageClass, LLVMSetLinkage,
};
use llvm_sys::LLVMIntPredicate::LLVMIntEQ;
use llvm_sys::{LLVMDLLStorageClass, LLVMLinkage, LLVMType, LLVMValue};
use mir_llvm::{CodegenCx, UNNAMED};
use target::spec::Target;

use crate::compilation_unit::OsdiModule;
use crate::metadata::para_ty_flags;

pub(crate) fn qualified_name(db: &CompilationDB, param: Parameter) -> String {
    let module = param.declaring_module(db).expect("OOMR must target a module localparam");
    format!("{}.{}", module.name(db), param.name(db))
}

pub(crate) fn export<'ll>(
    cx: &CodegenCx<'_, 'll>,
    db: &CompilationDB,
    modules: &[OsdiModule<'_>],
    descriptors: &'ll LLVMValue,
    descriptor_ty: &'ll LLVMType,
    target: &Target,
) {
    let empty = |m: &OsdiModule<'_>| m.oomr_imports.is_empty() && m.oomr_exports.is_empty();
    if modules.iter().all(empty) {
        return;
    }

    let ref_ty = cx.ty_struct("OsdiOomrParam", &[cx.ty_ptr(), cx.ty_int()]);
    let extension_ty =
        cx.ty_struct("OsdiOomr", &[cx.ty_int(), cx.ty_ptr(), cx.ty_int(), cx.ty_ptr()]);
    let descriptors_ty = cx.ty_array(descriptor_ty, modules.len() as u32);
    let lookup = cx.declare_ext_fn("osdi_oomr", cx.ty_func(&[cx.ty_ptr()], cx.ty_ptr()));
    let entry_for = |name: &str, param: Parameter| {
        cx.const_struct(
            ref_ty,
            &[cx.const_str_uninterned(name), cx.const_unsigned_int(para_ty_flags(&param.ty(db)))],
        )
    };

    unsafe {
        // On ELF, compare against this image's descriptor array even when a
        // host loads more than one OSDI library into the global namespace.
        let descriptors = if !target.options.is_like_windows && !target.options.is_like_osx {
            let local = LLVMAddAlias2(
                NonNull::from(cx.llmod).as_ptr(),
                NonNull::from(descriptors_ty).as_ptr(),
                0,
                NonNull::from(descriptors).as_ptr(),
                c"osdi_oomr_descriptors".as_ptr(),
            );
            LLVMSetLinkage(local, LLVMLinkage::LLVMInternalLinkage);
            &*local
        } else {
            descriptors
        };
        let lookup = NonNull::from(lookup).as_ptr();
        LLVMSetDLLStorageClass(lookup, LLVMDLLStorageClass::LLVMDLLExportStorageClass);
        let context = NonNull::from(cx.llcx).as_ptr();
        let builder = LLVMCreateBuilderInContext(context);
        let entry = LLVMAppendBasicBlockInContext(context, lookup, c"entry".as_ptr());
        LLVMPositionBuilderAtEnd(builder, entry);
        let requested = LLVMGetParam(lookup, 0);
        let mut result = NonNull::from(cx.const_null_ptr()).as_ptr();
        for (index, module) in modules.iter().enumerate() {
            if empty(module) {
                continue;
            }
            let refs: Vec<_> = module
                .oomr_imports
                .iter()
                .map(|&binding| entry_for(&qualified_name(db, binding), binding))
                .collect();
            let exports: Vec<_> =
                module.oomr_exports.iter().map(|&p| entry_for(&p.name(db), p)).collect();
            let extension = cx.const_struct(
                extension_ty,
                &[
                    cx.const_unsigned_int(refs.len() as u32),
                    cx.const_arr_ptr(ref_ty, &refs),
                    cx.const_unsigned_int(exports.len() as u32),
                    cx.const_arr_ptr(ref_ty, &exports),
                ],
            );
            let extension = cx.global_const(extension_ty, extension);
            let descriptor = cx.const_gep(
                descriptors_ty,
                descriptors,
                &[cx.const_int(0), cx.const_unsigned_int(index as u32)],
            );
            let matches = LLVMBuildICmp(
                builder,
                LLVMIntEQ,
                requested,
                NonNull::from(descriptor).as_ptr(),
                UNNAMED,
            );
            result = LLVMBuildSelect(
                builder,
                matches,
                NonNull::from(extension).as_ptr(),
                result,
                UNNAMED,
            );
        }
        LLVMBuildRet(builder, result);
        LLVMDisposeBuilder(builder);
    }
}
