#set page(paper: "a5", margin: 1.4cm, numbering: "1")
#set text(font: "Libertinus Serif", size: 10.5pt)
#set par(justify: true)
#set heading(numbering: "1.")
#set math.equation(numbering: "(1)")

#let navy = rgb("#1e4e79")
#let rust = rgb("#a3341f")
#let sage = rgb("#2f6f5e")

#let idea(body) = block(width: 100%, inset: 8pt, fill: rgb("#fdf3e7"),
  stroke: (left: 2.5pt + rgb("#c26a1b")), body)
#let theorem(name, body) = block(width: 100%, inset: 9pt, radius: 3pt, fill: rgb("#eaf1f8"))[
  #text(weight: 700, fill: navy)[Theorem (#name).] #body]
#let tag(t) = box(inset: (x: 3pt, y: 1pt), radius: 2pt, outset: (y: 1pt), fill: sage,
  text(size: 7.5pt, weight: 700, fill: white, t))

#align(center)[
  #text(size: 17pt, weight: 700, fill: navy)[Root Finding]
  #v(-4pt)
  #text(fill: luma(110))[Notes for the numerical analysis exam]
]

#idea[*How to read these notes.* Every method comes with the idea first, then
the formula, then what can go wrong. Say each formula out loud before moving on.]

= Newton's method #tag("EXAM")

To find a zero of a differentiable $f$, replace the function with its tangent
at the current point $x_k$ and take the zero of the tangent:
$ x_(k+1) = x_k - f(x_k) / (f'(x_k)) $ <newton>

#theorem[local convergence][If $f in C^2$, $f(alpha) = 0$ and
$f'(alpha) != 0$, there is $delta > 0$ such that for every
$x_0 in [alpha - delta, alpha + delta]$ the iteration in @newton converges to
$alpha$, and
$ lim_(k -> oo) (|x_(k+1) - alpha|) / (|x_k - alpha|^2) = (|f''(alpha)|) / (2 |f'(alpha)|) $]

The number of correct digits roughly *doubles* at every step. When the root is
multiple, convergence drops to linear: use the modified step $x_(k+1) = x_k - m f(x_k) / f'(x_k)$.

= Comparing methods

#table(columns: 3, stroke: 0.5pt + luma(180), inset: 5pt,
  [*Method*], [*Order*], [*Needs*],
  [Bisection], [1], [a sign change],
  [Secant], [$(1 + sqrt(5)) / 2$], [two starting points],
  [Newton], [2], [the derivative $f'$],
)

#figure(image("convergence.png", width: 85%),
  caption: [Correct digits per iteration: Newton (red) doubles them at every step, bisection (blue) gains about one every three steps.])

= In practice

+ Bracket the root first, so you know $delta$ is not a guess.
+ Stop when $|x_(k+1) - x_k| < epsilon$, not when $f(x_k)$ is small.
+ Watch out for:
  - a derivative close to zero,
  - a starting point far from $alpha$.

```python
def newton(f, df, x, tol=1e-12):
    while True:
        step = f(x) / df(x)
        x -= step
        if abs(step) < tol:
            return x
```

For systems, $f'$ becomes the Jacobian and each step solves a linear system.
For $bold(f)(x, y) = (x^2 + y^2 - 1, x - y)$:
$ J(bold(x)_k) bold(s)_k = -bold(f)(bold(x)_k), quad
  J = mat(2x, 2y; 1, -1) $
