#set page(width: 9cm, height: auto, margin: 8pt)
#set text(lang: "it", hyphenate: true)
#set par(justify: true)
Un paragrafo stretto con parole lunghissime come incomprensibilmente e precipitevolissimevolmente da sillabare.\
Riga forzata.

- uno
  - annidato
- due

#grid(columns: 2, gutter: 4pt, [cella A], [cella B])

#block(stroke: (left: 2pt + red), inset: 4pt)[Bordo a sinistra *forte*.]

```rust
fn main() { println!("ciao"); }
```

#figure(rect(width: 20pt, height: 10pt, fill: blue), caption: [Una figura])
