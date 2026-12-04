use std::hash::BuildHasherDefault;

use hir::{CompilationDB, ParamSysFun, Parameter};
use indexmap::IndexMap;
use rustc_hash::FxHasher;
use smol_str::SmolStr;

use crate::module_info::{ModuleInfo, ParamInfo};
use crate::paramset_info::{HiddenParam, ParamsetInfo};

/// A common compilation target: representing either a module or a paramset
#[derive(Clone, Copy)]
pub enum DeviceInfo<'a> {
    Module(&'a ModuleInfo),
    Paramset(&'a ParamsetInfo, &'a ModuleInfo),
}

impl<'a> DeviceInfo<'a> {
    pub fn name(&self, db: &CompilationDB) -> String {
        match self {
            DeviceInfo::Module(module) => module.module.name(db),
            DeviceInfo::Paramset(paramset, _) => paramset.paramsets[0].name(db),
        }
    }

    pub fn module_info(&self) -> &ModuleInfo {
        match self {
            DeviceInfo::Module(module) => module,
            DeviceInfo::Paramset(_, base) => base,
        }
    }

    pub fn params(&self) -> &IndexMap<Parameter, ParamInfo, BuildHasherDefault<FxHasher>> {
        match self {
            DeviceInfo::Module(module) => &module.params,
            DeviceInfo::Paramset(paramset, _) => &paramset.params,
        }
    }

    pub fn hidden_params(&self) -> &[HiddenParam] {
        match self {
            DeviceInfo::Module(_) => &[],
            DeviceInfo::Paramset(paramset, _) => &paramset.hidden_params,
        }
    }

    pub fn sys_fun_alias(
        &self,
    ) -> &IndexMap<ParamSysFun, Vec<SmolStr>, BuildHasherDefault<FxHasher>> {
        match self {
            DeviceInfo::Module(module) => &module.sys_fun_alias,
            DeviceInfo::Paramset(paramset, _) => &paramset.sys_fun_alias,
        }
    }
}
