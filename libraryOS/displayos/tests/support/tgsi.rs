//! Runs the desktop's GPU programs on the host: as much of TGSI as they
//! use. A program is read from the text the guest sends to the device, so a
//! test sees what the device sees.
#![allow(dead_code)]

type Value = [f32; 4];

/// What a program reads that is not in its text.
pub struct Inputs<'a> {
    pub inputs: &'a [Value],
    pub constants: &'a [Value],
    /// The texel of a sampler at a place.
    pub texture: &'a dyn Fn(usize, [f32; 2]) -> Value,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum File {
    In,
    Const,
    Temp,
    Imm,
    Out,
    Sampler,
    /// `2D` behind a texture's sampler.
    Shape,
}

#[derive(Clone, Copy, Debug)]
struct Operand {
    file: File,
    index: usize,
    swizzle: [usize; 4],
    /// Which components are written, of a destination.
    mask: [bool; 4],
    negative: bool,
}

fn operand(text: &str) -> Operand {
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let shape = |file| Operand {
        file,
        index: 0,
        swizzle: [0, 1, 2, 3],
        mask: [true; 4],
        negative,
    };
    if text == "2D" {
        return shape(File::Shape);
    }
    let (name, rest) = text.split_once('[').expect(text);
    let (index, rest) = rest.split_once(']').expect(text);
    let file = match name {
        "IN" => File::In,
        "CONST" => File::Const,
        "TEMP" => File::Temp,
        "IMM" => File::Imm,
        "OUT" => File::Out,
        "SAMP" => File::Sampler,
        _ => panic!("{text}"),
    };
    let mut own = shape(file);
    own.index = index.parse().expect(text);
    if let Some(parts) = rest.strip_prefix('.') {
        let at: Vec<usize> = parts.chars().map(|c| "xyzw".find(c).expect(text)).collect();
        own.mask = [false; 4];
        for part in &at {
            own.mask[*part] = true;
        }
        // A short one is a mask; what is read is always four long.
        if at.len() == 4 {
            own.swizzle.copy_from_slice(&at);
        }
    }
    own
}

/// Runs `source` and returns what it writes; `None` when it drops the
/// fragment.
pub fn run(source: &str, given: &Inputs<'_>) -> Option<Vec<Value>> {
    let mut immediates: Vec<Value> = Vec::new();
    let mut code: Vec<(&str, Vec<Operand>)> = Vec::new();
    for line in source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if line.starts_with("IMM[") {
            let numbers = line.split_once('{').expect(line).1.trim_end_matches('}');
            let numbers: Vec<f32> = numbers
                .split(',')
                .map(|n| n.trim().parse().expect(line))
                .collect();
            immediates.push(numbers.try_into().expect(line));
        } else if let Some((at, rest)) = line.split_once(": ") {
            assert_eq!(at.parse::<usize>().ok(), Some(code.len()), "{line}");
            let (op, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            let operands = rest
                .split(", ")
                .filter(|part| !part.is_empty())
                .map(operand)
                .collect();
            code.push((op, operands));
        }
    }
    let mut temps = [[0.0f32; 4]; 16];
    let mut outs = vec![[0.0f32; 4]; 8];
    let mut at = 0;
    while at < code.len() {
        let (op, operands) = &code[at];
        let read = |temps: &[Value; 16], n: usize| -> Value {
            let own = operands[n];
            let from = match own.file {
                File::In => given.inputs[own.index],
                File::Const => given.constants[own.index],
                File::Temp => temps[own.index],
                File::Imm => immediates[own.index],
                _ => panic!("{op} reads {own:?}"),
            };
            own.swizzle
                .map(|c| if own.negative { -from[c] } else { from[c] })
        };
        // To the end of this block: past ELSE or ENDIF.
        let skip = |mut at: usize, stop_at_else: bool| {
            let mut depth = 0;
            loop {
                at += 1;
                match code[at].0 {
                    "IF" => depth += 1,
                    "ENDIF" if depth == 0 => return at,
                    "ENDIF" => depth -= 1,
                    "ELSE" if depth == 0 && stop_at_else => return at,
                    _ => {}
                }
            }
        };
        match *op {
            "END" => break,
            "KILL" => return None,
            "ENDIF" => {}
            "ELSE" => at = skip(at, false),
            "IF" => {
                if read(&temps, 0)[0] == 0.0 {
                    at = skip(at, true);
                }
            }
            _ => {
                let (name, saturated) = match op.strip_suffix("_SAT") {
                    Some(name) => (name, true),
                    None => (*op, false),
                };
                let a = read(&temps, 1);
                let b = |n: usize| read(&temps, n);
                let each = |f: &dyn Fn(usize) -> f32| -> Value { core::array::from_fn(f) };
                let truth = |v: bool| if v { 1.0 } else { 0.0 };
                let value = match name {
                    "MOV" => a,
                    "ABS" => a.map(f32::abs),
                    "FLR" => a.map(f32::floor),
                    "SQRT" => [a[0].sqrt(); 4],
                    "SIN" => [a[0].sin(); 4],
                    "EX2" => [a[0].exp2(); 4],
                    "ADD" => each(&|i| a[i] + b(2)[i]),
                    "SUB" => each(&|i| a[i] - b(2)[i]),
                    "MUL" => each(&|i| a[i] * b(2)[i]),
                    "DIV" => each(&|i| a[i] / b(2)[i]),
                    "MIN" => each(&|i| a[i].min(b(2)[i])),
                    "MAX" => each(&|i| a[i].max(b(2)[i])),
                    "SEQ" => each(&|i| truth(a[i] == b(2)[i])),
                    "SLT" => each(&|i| truth(a[i] < b(2)[i])),
                    "SGE" => each(&|i| truth(a[i] >= b(2)[i])),
                    "POW" => [a[0].powf(b(2)[0]); 4],
                    "DP2" => [a[0] * b(2)[0] + a[1] * b(2)[1]; 4],
                    "MAD" => each(&|i| a[i] * b(2)[i] + b(3)[i]),
                    "LRP" => each(&|i| a[i] * b(2)[i] + (1.0 - a[i]) * b(3)[i]),
                    "CMP" => each(&|i| if a[i] < 0.0 { b(2)[i] } else { b(3)[i] }),
                    "TEX" => (given.texture)(operands[2].index, [a[0], a[1]]),
                    _ => panic!("{op} is not known here"),
                };
                let to = operands[0];
                let own = match to.file {
                    File::Temp => &mut temps[to.index],
                    File::Out => &mut outs[to.index],
                    _ => panic!("{op} writes {to:?}"),
                };
                for i in 0..4 {
                    if to.mask[i] {
                        own[i] = if saturated {
                            value[i].clamp(0.0, 1.0)
                        } else {
                            value[i]
                        };
                    }
                }
            }
        }
        at += 1;
    }
    Some(outs)
}

/// The constants of a stage, from the words of the command that sets them.
pub fn constants(words: &[u32]) -> Vec<Value> {
    words
        .chunks(4)
        .map(|own| core::array::from_fn(|i| own.get(i).map_or(0.0, |word| f32::from_bits(*word))))
        .collect()
}
