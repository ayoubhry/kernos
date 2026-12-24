//! Petits programmes invités qui valident le moteur sans système d'exploitation.

/// Réponse à `CPUID` 0x40000000, par laquelle un invité identifie son hyperviseur.
pub const HYPERVISOR_SIGNATURE: &[u8; 12] = b"VMStudio VMM";

/// Adresse MMIO lue puis incrémentée (à +4) par la démo 64 bits.
pub const MMIO_TEST_ADDR: u32 = 0xD000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Demo {
    /// Mode réel 16 bits : le jalon « Hello from VM » de la Phase 1.
    RealMode,
    /// Mode long 64 bits : E/S `rep`, `CPUID` et MMIO.
    LongMode,
}

pub const REAL_MODE_ENTRY: u16 = 0x1000;
pub const LONG_MODE_ENTRY: u64 = 0x1_0000;

pub fn real_mode_program() -> Vec<u8> {
    let mut code = vec![
        0xBA, 0xF8, 0x03, // mov dx, 0x3F8
        0xBE, 0x0F, 0x10, // mov si, 0x100F (message)
        0xAC, //             lodsb
        0x84, 0xC0, //       test al, al
        0x74, 0x03, //       jz fin
        0xEE, //             out dx, al
        0xEB, 0xF8, //       jmp lodsb
        0xF4, //             fin: hlt
    ];
    code.extend(b"Hello from VM\n\0");
    code
}

pub fn long_mode_program() -> Vec<u8> {
    const SIGNATURE_AT: usize = 76;
    const MESSAGE_AT: usize = SIGNATURE_AT + HYPERVISOR_SIGNATURE.len() + 1;
    const MESSAGE: &[u8] = b"Hello from VM (64 bits), hyperviseur : ";

    let mut code = Vec::new();
    code.extend([0xBA, 0xF8, 0x03, 0x00, 0x00]); //    mov edx, 0x3F8
    rip_relative(&mut code, &[0x48, 0x8D, 0x35], MESSAGE_AT); // lea rsi, [message]
    code.push(0xB9); //                                mov ecx, longueur
    code.extend((MESSAGE.len() as u32).to_le_bytes());
    code.extend([0xF3, 0x6E]); //                      rep outsb

    code.extend([0xB8, 0x00, 0x00, 0x00, 0x40]); //    mov eax, 0x40000000
    code.extend([0x0F, 0xA2]); //                      cpuid
    rip_relative(&mut code, &[0x89, 0x1D], SIGNATURE_AT); //     mov [signature], ebx
    rip_relative(&mut code, &[0x89, 0x0D], SIGNATURE_AT + 4); // mov [signature+4], ecx
    rip_relative(&mut code, &[0x89, 0x15], SIGNATURE_AT + 8); // mov [signature+8], edx
    code.extend([0xBA, 0xF8, 0x03, 0x00, 0x00]); //    mov edx, 0x3F8
    rip_relative(&mut code, &[0x48, 0x8D, 0x35], SIGNATURE_AT); // lea rsi, [signature]
    code.extend([0xB9, 0x0D, 0x00, 0x00, 0x00]); //    mov ecx, 13
    code.extend([0xF3, 0x6E]); //                      rep outsb

    code.push(0xBB); //                                mov ebx, MMIO_TEST_ADDR
    code.extend(MMIO_TEST_ADDR.to_le_bytes());
    code.extend([0x8B, 0x03]); //                      mov eax, [rbx]
    code.extend([0xFF, 0xC0]); //                      inc eax
    code.extend([0x89, 0x43, 0x04]); //                mov [rbx+4], eax
    code.push(0xF4); //                                hlt

    assert_eq!(code.len(), SIGNATURE_AT);
    code.extend([0; HYPERVISOR_SIGNATURE.len()]);
    code.push(b'\n');
    code.extend(MESSAGE);
    code
}

/// Ajoute `opcode` suivi du déplacement 32 bits vers `target`.
fn rip_relative(code: &mut Vec<u8>, opcode: &[u8], target: usize) {
    code.extend(opcode);
    let next_instruction = code.len() + 4;
    code.extend((target as i32 - next_instruction as i32).to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_mode_demo_fits_the_milestone() {
        let program = real_mode_program();
        assert!(program.len() <= 50);
        // L'opérande de `mov si` doit désigner le message.
        let message = u16::from_le_bytes([program[4], program[5]]) - REAL_MODE_ENTRY;
        assert!(program[message.into()..].starts_with(b"Hello from VM"));
    }

    #[test]
    fn long_mode_demo_has_consistent_offsets() {
        assert!(long_mode_program().ends_with(b"hyperviseur : "));
    }
}
