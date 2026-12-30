//! Where Linux BYOND bumps an obj's or mob's change counter, and where it puts
//! a new obj or mob into its table: the sites the atom notes patch. Read on
//! 516.1687 and listed in reference/symbols/functions.md
//! (`atom_bump_change_counter`, `create_obj`, `create_mob`).

use crate::symbols;
use byond_scan::{Module, Signature, SignatureTreatment};
use iced_x86::{Code, Decoder, DecoderOptions, Instruction, OpKind, Register as Reg};
use inline_hook::Register;

pub struct Sites {
	/// Each bump's `mov [atom+counter], ax`, with the atom's register.
	pub bumps: Vec<(usize, Register)>,
	/// `create_obj`'s `mov [table+id*4], obj`, with the id's register.
	pub obj_created: (usize, Register),
	pub mob_created: (usize, Register),
}

/// Every site, each checked to be the instruction it should be. Any surprise
/// is an error rather than a site left out, since a missing site means
/// changes the recording never shows.
pub fn find() -> Result<Sites, String> {
	let module = Module::current().map_err(|err| format!("BYOND module not found: {err}"))?;
	let offset = symbols::get().atom_change_counter_offset as u32;
	let [a, b, c, d] = offset.to_le_bytes();
	let counter = format!("{a:02X} {b:02X} {c:02X} {d:02X}");
	// every bump stores right after a `cmovz` picks the new count. 15 store
	// next, the 4 that link or unlink a loc pop a call's arguments in between
	let mut bumps = Vec::with_capacity(19);
	for (mask, count, store_at) in [
		(format!("0F 44 ?? 66 89 ?? {counter}"), 15, 3),
		(format!("0F 44 ?? 83 C4 10 66 89 ?? {counter}"), 4, 6),
	] {
		for hit in hits(&module, &mask, count, "atom_bump_change_counter")? {
			let site = hit + store_at;
			bumps.push((site, bump_register(&module, site, offset)?));
		}
	}
	// the load and the byte store after each table store keep them unique
	let [obj_created, mob_created] = [
		("89 3C 98 A1 ?? ?? ?? ?? C6 04 18 00", "create_obj"),
		("89 1C A8 A1 ?? ?? ?? ?? C6 04 28 00", "create_mob"),
	]
	.map(|(mask, name)| -> Result<(usize, Register), String> {
		let site = hits(&module, mask, 1, name)?[0];
		Ok((site, table_store_register(&module, site)?))
	});
	Ok(Sites {
		bumps,
		obj_created: obj_created?,
		mob_created: mob_created?,
	})
}

fn hits(
	module: &Module,
	mask: &str,
	count: usize,
	name: &'static str,
) -> Result<Vec<usize>, String> {
	let hits = Signature::new(SignatureTreatment::NoOffset, mask)
		.find_all(module, name)
		.map_err(|err| format!("{name}: {err}"))?;
	if hits.len() != count {
		return Err(format!(
			"{name}: `{mask}` matched {} times, not {count}",
			hits.len()
		));
	}
	Ok(hits)
}

fn decode(module: &Module, address: usize) -> Instruction {
	let offset = address - module.range_start();
	let end = (offset + 15).min(module.range().len());
	Decoder::with_ip(
		32,
		&module.range()[offset..end],
		address as u64,
		DecoderOptions::NONE,
	)
	.decode()
}

/// `mov [atom+counter], ax`: the atom's register.
fn bump_register(module: &Module, site: usize, offset: u32) -> Result<Register, String> {
	let store = decode(module, site);
	let fits = store.code() == Code::Mov_rm16_r16
		&& store.op0_kind() == OpKind::Memory
		&& store.op1_register() == Reg::AX
		&& store.memory_index() == Reg::None
		&& store.memory_displacement32() == offset
		&& store.len() == 7;
	if !fits {
		return Err(format!(
			"the counter bump at {site:#x} is not `mov [atom+{offset:#x}], ax`"
		));
	}
	noted(store.memory_base()).ok_or_else(|| {
		format!(
			"the counter bump at {site:#x} has its atom in {:?}",
			store.memory_base()
		)
	})
}

/// `mov [eax+id*4], atom`: the id's register.
fn table_store_register(module: &Module, site: usize) -> Result<Register, String> {
	let store = decode(module, site);
	let fits = store.code() == Code::Mov_rm32_r32
		&& store.op0_kind() == OpKind::Memory
		&& store.memory_base() == Reg::EAX
		&& store.memory_index_scale() == 4
		&& store.memory_displacement32() == 0;
	if !fits {
		return Err(format!(
			"the table store at {site:#x} is not `mov [eax+id*4], atom`"
		));
	}
	noted(store.memory_index()).ok_or_else(|| {
		format!(
			"the table store at {site:#x} has its id in {:?}",
			store.memory_index()
		)
	})
}

/// The stub cannot note ecx or esp.
fn noted(register: Reg) -> Option<Register> {
	match register {
		Reg::EAX => Some(Register::Eax),
		Reg::EDX => Some(Register::Edx),
		Reg::EBX => Some(Register::Ebx),
		Reg::EBP => Some(Register::Ebp),
		Reg::ESI => Some(Register::Esi),
		Reg::EDI => Some(Register::Edi),
		_ => None,
	}
}
