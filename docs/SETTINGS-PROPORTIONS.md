# Proporzioni e leggibilità delle Impostazioni

Le 26 sezioni usano una sola gerarchia di titoli, lo stesso passo verticale,
la stessa dimensione per le icone di categoria e gli stessi interruttori.
I descrittivi seguono la dimensione del carattere GTK invece di essere
forzati a 11 pixel; la differenza tra titolo pagina e testo descrittivo è
più contenuta. I temi Melania Light, Dark e Aero e le icone approvate
rimangono distinti e immutati. I controlli conservano le azioni già disponibili.

La finestra iniziale tiene conto della geometria dello schermo, lasciando
margine per la barra del desktop. Su finestre iniziali molto strette il menu
laterale è richiamabile dal pulsante in alto a sinistra o con `Ctrl+B`.
Lo scorrimento è indipendente per navigazione e pagina; una nuova sezione
parte dal proprio titolo. Le pagine non visibili non determinano le
dimensioni minime di quella attiva. In una finestra particolarmente stretta,
lo scorrimento orizzontale rende raggiungibili anche i controlli più larghi.

## Collaudo ripetibile

```sh
cargo build -p melania-settings
cargo test -p melania-settings
python3 -m unittest discover -s tests -p 'test_settings*.py'
bash scripts/audit-settings-proportions-gtk.sh
```

L'ultima verifica richiede GTK, Xvfb, xdotool, scrot, D-Bus e Python/Pillow.
Avvia l'app reale con una configurazione isolata e le icone Fluent generate
dai sorgenti; cattura le sezioni Sistema, Aspetto, Pannello e Scrivania a
1280×800, 1024×600 e 800×600. A 1024×600 verifica tutti e tre i temi;
a 800×600 verifica anche che la scorciatoia riapra e richiuda il menu.
La registrazione delle geometrie GTK è attiva solo durante il test.
I fotogrammi e i log sono raccolti in `reports/settings-proportions/`.

Questi controlli non richiedono modifiche alla configurazione globale del
desktop, non cambiano la sessione scelta all'accesso e non interagiscono
con i controlli hardware. Il controllo finale rende comunque opportuno
provare le finestre anche nella sessione grafica di destinazione.
