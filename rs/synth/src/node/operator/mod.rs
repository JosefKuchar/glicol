mod mul;
pub use mul::Mul;
mod add;
pub use add::*;

use crate::{Buffer, Input};
use hashbrown::HashMap;

fn apply_op<const N: usize>(
    inputs: &mut HashMap<usize, Input<N>>,
    input_order: &[usize],
    output: &mut [Buffer<N>],
    val: f32,
    op: impl Fn(f32, f32) -> f32 + Copy,
) {
    let (main, other) = match inputs.len() {
        1 => (inputs.values().next().unwrap().buffers(), None),
        2 => (
            inputs[&input_order[0]].buffers(),
            Some(inputs[&input_order[1]].buffers()),
        ),
        _ => return,
    };
    // Channel c uses input channel c, or channel 0 for mono inputs. Each output channel is
    // one vectorisable loop; when both operands of the right channel are the left
    // channel's, it is a copy.
    let run = |out: &mut Buffer<N>, a: &Buffer<N>, b: Option<&Buffer<N>>| match b {
        None => {
            for (o, x) in out.iter_mut().zip(a.iter()) {
                *o = op(*x, val);
            }
        }
        Some(b) => {
            for ((o, x), y) in out.iter_mut().zip(a.iter()).zip(b.iter()) {
                *o = op(*x, *y);
            }
        }
    };
    let (out_left, out_right) = output.split_at_mut(1);
    run(&mut out_left[0], &main[0], other.map(|o| &o[0]));
    if let [out_right, ..] = out_right {
        let a = main.get(1);
        let b = other.and_then(|o| o.get(1));
        if a.is_none() && b.is_none() {
            out_right.copy_from_slice(&out_left[0]);
        } else {
            run(
                out_right,
                a.unwrap_or(&main[0]),
                other.map(|o| b.unwrap_or(&o[0])),
            );
        }
    }
}
