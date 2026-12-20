# A melody in numbers

Try **Edit** to change a note. Press **Ctrl+S** to preview it or **Esc** to undo your edit.

| Interval | Frequency ratio | From A4 |
| --- | ---: | ---: |
| Unison | 1 : 1 | 440 Hz |
| Octave | 2 : 1 | 880 Hz |

Each octave doubles the frequency. For $n$ semitones above A4, $f(n) = 440 \cdot 2^{n/12}$.

```rust
fn hz(n: f64) -> f64 {
    440.0 * 2.0_f64.powf(n / 12.0)
}
```
---
**Try the score.** Click a note to find it in the ABC source. Change a letter to move the note.

```abc
X:1
M:4/4
L:1/8
K:Am
A2 Bc d2 cB | A2 E2 A4 | c2 de a2 ge | d2 B2 A4 |]
```
