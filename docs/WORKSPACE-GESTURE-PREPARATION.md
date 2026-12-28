# Preparazione delle transizioni gestuali tra spazi di lavoro

Questa fase è **sperimentale, non attiva nelle build normali**. Non modifica
la sessione predefinita e non attiva la gestione del touchpad su dispositivi
fisici. Il modello Rust separa il riconoscimento dalla mappatura delle
finestre. Distingue il numero di dita configurato (tre o quattro), la
direzione invertibile, la distanza di riferimento, la soglia di conferma,
la cancellazione e la preferenza di movimento ridotto. Una gesture
verticale, dati non finiti, una destinazione oltre il bordo o un annullamento
non cambiano lo spazio attivo.

Il prototipo del renderer annidato, compilabile solo con la feature
`workspace-gesture-fixture`, trasla le vere superfici Wayland dei due spazi
adiacenti in base alla distanza del campione. Ciascuna area è ritagliata
nella propria viewport. Mappatura e focus restano sullo spazio corrente
durante il movimento; la conferma usa il normale cambio di spazio. Un
evento normale o una modifica IPC della sessione interrompe l'anteprima.
Con movimento ridotto non si spostano i pixel prima della conferma.

Il collaudo usa campioni sintetici espliciti in una socket privata della
build di test, con due reali client GTK e confronto delle posizioni
effettivamente renderizzate. Non si apre, configura o simula un touchpad
fisico. Le build ordinarie non contengono l'endpoint fixture.

## Prerequisiti rimasti

- Il backend annidato Winit di Smithay 0.7 non consegna gli eventi swipe
  del touchpad; i tipi di evento gesture sono `UnusedEvent`. La consegna
  fisica richiede il backend libinput e l'integrazione con il ciclo di vita
  dei dispositivi, la sessione, il blocco schermo e i grab.
- Il bridge nativo attuale espone un solo spazio di lavoro. Prima di
  collegare una gesture fisica occorre implementare la mappatura e il
  controllo degli spazi multipli nel backend nativo, con comportamento
  coerente su più monitor.
- La panoramica delle finestre non ha ancora una vista nativa. La gesture
  di panoramica, le preferenze accessibili all'utente e il collaudo fisico
  rimangono da realizzare; non è esposta un'opzione priva di backend.
- Nessun comportamento della sessione Labwc viene cambiato.
