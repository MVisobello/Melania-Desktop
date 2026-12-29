# Collaudo delle proporzioni di Start

Il menu conserva la struttura a due colonne, Luna A, le icone Fluent
e le funzioni già approvate. Questo collaudo va svolto sulla sessione
grafica reale: una verifica del sorgente **non** dimostra le allocazioni GTK.

## Test automatici del modello

```sh
cargo test -p melania-panel start_layout
python3 -m unittest discover -s tests -p 'test_start_responsive_layout.py'
```

## Verifica su una sessione labwc annidata

Con la normale build Melania già pronta, dalla radice del progetto,
creare una configurazione separata e usare il launcher di prova esistente.
Nessuna sostituzione del login grafico o delle preferenze del desktop ospite:

```sh
test_config="$(mktemp -d)"
XDG_CONFIG_HOME="$test_config" MELANIA_SMOKE_START_LAYOUT=1 \
  MELANIA_SMOKE_START_SEARCH=1 bash scripts/melania-labwc-session --nested-test
```

Ridimensionare la finestra annidata a circa 1024×585, poi 800×600 e
1366×768 (dimensioni logiche). A ogni dimensione aprire Start, aspettare il
catalogo e controllare il log `MELANIA_START_LAYOUT_ALLOC`: riporta la vera
allocazione GTK della superficie, della ricerca, delle categorie, dei risultati
e del footer, non un'immagine ricostruita. Lo spazio occupato dalla barra e i
margini non devono spingere Start oltre l'area visibile.

- Verificare che entrambe le colonne rimangano contemporaneamente visibili;
  l'elenco delle categorie e quello delle app scorrono indipendentemente.
- Scorrere fino a Recenti, selezionare un gruppo, poi effettuare una ricerca
  con risultati, anche dopo aver portato l'elenco in fondo. Il primo risultato
  deve tornare visibile e Invio deve attivarlo.
- Aprire Preferiti (fino a otto elementi): il footer non deve essere spinto
  fuori dallo schermo, nemmeno su un'uscita bassa.
- Verificare che placeholder, testo, profilo, ingranaggio e alimentazione
  abbiano contrasto e aree cliccabili leggibili nei temi Aero, chiaro, scuro
  e ad alto contrasto. Il profilo non deve coprire la ricerca.
- Chiudere e riaprire Start con clic ed Esc; Luna A non deve restare
  evidenziata quando la superficie annidata è nascosta.
- Acquisire screenshot reali come evidenza prima/dopo, alla stessa dimensione.

Eseguire localmente senza consumare la quota Actions; i test Rust e i
controlli di accessibilità non sostituiscono il riscontro visivo.
