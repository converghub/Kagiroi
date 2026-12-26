//! Compile requested note measurements to the standard Dawn panel ABI.
//! The program can read selected aggregates through shell.value and has no
//! memory, filesystem or network imports.
extern crate alloc;
use alloc::vec::Vec;
use wasm_encoder::{
    BlockType, CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection,
    ImportSection, Instruction as Op, Module, TypeSection, ValType,
};

pub const MAX_FIELDS: usize = 3;
pub const PROGRESS: u8 = 4;

/// Empty selection is the original identity panel, including its on-disk
/// bytes. Custom selections map output slots to aggregate IDs or percent done.
pub fn compile(fields: &[u8]) -> Option<Vec<u8>> {
    if fields.len() > MAX_FIELDS
        || fields
            .iter()
            .enumerate()
            .any(|(n, id)| *id > PROGRESS || fields[..n].contains(id))
    {
        return None;
    }
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32], [ValType::I64]);
    let mut imports = ImportSection::new();
    imports.import("shell", "value", EntityType::Function(0));
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    let mut exports = ExportSection::new();
    exports.export("panel_value", ExportKind::Func, 1);
    let mut body = Function::new([]);
    if fields.is_empty() {
        body.instruction(&Op::LocalGet(0)).instruction(&Op::Call(0));
    } else {
        for (slot, &field) in fields.iter().enumerate() {
            body.instruction(&Op::LocalGet(0))
                .instruction(&Op::I32Const(slot as i32))
                .instruction(&Op::I32Eq)
                .instruction(&Op::If(BlockType::Empty));
            if field == PROGRESS {
                checklist_total(&mut body);
                body.instruction(&Op::I64Eqz)
                    .instruction(&Op::If(BlockType::Result(ValType::I64)))
                    .instruction(&Op::I64Const(0))
                    .instruction(&Op::Else);
                aggregate(&mut body, 3);
                body.instruction(&Op::I64Const(100))
                    .instruction(&Op::I64Mul);
                checklist_total(&mut body);
                body.instruction(&Op::I64DivU).instruction(&Op::End);
            } else {
                aggregate(&mut body, field);
            }
            body.instruction(&Op::Return).instruction(&Op::End);
        }
        body.instruction(&Op::I64Const(0));
    }
    body.instruction(&Op::End);
    let mut code = CodeSection::new();
    code.function(&body);
    let mut module = Module::new();
    module
        .section(&types)
        .section(&imports)
        .section(&funcs)
        .section(&exports)
        .section(&code);
    Some(module.finish())
}

fn aggregate(body: &mut Function, id: u8) {
    body.instruction(&Op::I32Const(i32::from(id)))
        .instruction(&Op::Call(0));
}

fn checklist_total(body: &mut Function) {
    aggregate(body, 2);
    aggregate(body, 3);
    body.instruction(&Op::I64Add);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wasmi_panel::PanelProgram;

    #[test]
    fn existing_export_keeps_its_module_bytes() {
        let original = [
            0, 97, 115, 109, 1, 0, 0, 0, 1, 6, 1, 96, 1, 127, 1, 126, 2, 15, 1, 5, 115, 104, 101,
            108, 108, 5, 118, 97, 108, 117, 101, 0, 0, 3, 2, 1, 0, 7, 15, 1, 11, 112, 97, 110, 101,
            108, 95, 118, 97, 108, 117, 101, 0, 1, 10, 8, 1, 6, 0, 32, 0, 16, 0, 11,
        ];
        assert_eq!(compile(&[]).unwrap(), original);
    }

    #[test]
    fn generated_fields_execute_in_the_native_panel_vm() {
        let wasm = compile(&[PROGRESS, 2, 3]).unwrap();
        let mut panel = PanelProgram::load(&wasm).unwrap();
        let wanted = [true, true, true, false, false, false, false, false];
        assert_eq!(
            &panel.sample(&[5, 30, 1, 2], wanted).unwrap()[..3],
            &[66, 1, 2]
        );
        assert_eq!(&panel.sample(&[0; 4], wanted).unwrap()[..3], &[0, 0, 0]);
        assert!(compile(&[3, 3]).is_none());
        assert!(compile(&[8]).is_none());
        assert!(compile(&[0, 1, 2, 3]).is_none());
    }
}
