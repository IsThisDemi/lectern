#set page(paper: "a5", margin: 1.5cm, numbering: "1")
#set text(lang: "it")
#set heading(numbering: "1.1")
#set math.equation(numbering: "(1)")
#set par(justify: true)

= Metodo di Newton

Il *metodo di Newton* trova gli zeri di una funzione $f$ derivabile. Partendo da $x_0$, si costruisce la successione
$ x_(k+1) = x_k - f(x_k) / (f'(x_k)) $ <newton>
che converge _quadraticamente_ se $f'(alpha) != 0$, come mostra l'@newton. Una parola lunghissima: precipitevolissimevolmente.

== Errore

- primo punto
- secondo punto con #text(fill: red)[testo rosso]
+ uno
+ due

#table(columns: 2, [*Metodo*], [*Ordine*], [Bisezione], [1], [Newton], [2])

#block(fill: rgb("#eaf0f5"), inset: 6pt, radius: 3pt)[Un blocco con sfondo.]
