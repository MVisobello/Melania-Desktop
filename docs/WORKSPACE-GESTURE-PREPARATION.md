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

## Verifica delle capacità dei backend attuali

La sessione Melania predefinita usa Labwc; la configurazione Melania in
`integration/labwc/rc.xml` non contiene la sezione `<desktops>`. In Labwc il valore
predefinito è uno. Il bridge di produzione `scripts/melania-labwc-control.py`
espone `STATUS` con lo spazio 1 e accetta solo `WORKSPACE 1`: non dispone
ancora di uno stato autorevole per spazi multipli, né di un comando per
trasferire le finestre. L'esistenza di un selettore grafico o di una
preferenza che indica più spazi non dimostra l'effettiva disponibilità del
backend.

- Labwc supporta i comandi espliciti `GoToDesktop` e `SendToDesktop` quando
  più spazi sono configurati; il protocollo Wayland **ext-workspace** per
  osservare/attivare gli spazi è stato introdotto in Labwc 0.8.3. La
  versione 0.7.1 del target storico Ubuntu 24.04 non lo espone. Su versioni
  più recenti la presenza del protocollo in registry non equivale alla
  sua integrazione nel bridge Melania: occorre usare lo stato realmente
  osservato e non dedurlo da tasti inviati, nomi o preferenze.
- I gesti di un touchpad possono essere inoltrati ai client mediante
  `zwp_pointer_gestures_v1`; il manuale di configurazione di Labwc non
  prevede binding globali swipe→azioni. Un client ordinario riceve
  eventi solo per la propria superficie: non è un sostituto della
  gestione globale da parte del compositore. Un demone con accesso
  generalizzato a `/dev/input`, con privilegi aggiuntivi o che converta
  scorrimento normale in swipe non è una soluzione adottata.
- La dipendenza fissata Smithay 0.7.0 espone per Winit gli eventi delle
  gesture swipe come `UnusedEvent`. Gli eventi touch di Winit sono un
  altro tipo di ingresso, non costituiscono prova di touchpad; il
  compositore annidato attuale non li gestisce come input client.
  Il backend libinput nativo supporta gli eventi swipe, ma il bridge
  nativo Melania espone ancora un solo spazio. Prima di attivarli occorre
  una mappatura autorevole delle finestre su più spazi e più monitor,
  mantenendo le garanzie di sessione/VT, blocco, grab, cambio focus e
  rimozione dispositivo.

Il test non invasivo `bash scripts/smoke-workspace-labwc-capabilities.sh`
avvia il vero Labwc in un Xvfb e D-Bus privati, con la configurazione
predefinita immutata, osserva gli effettivi globali Wayland e usa
l'adattatore IPC di produzione con due reali client GTK Wayland. Verifica
che le richieste non supportate siano rifiutate, che lo stato dichiarato
resti lo spazio 1, e che le finestre e la loro attivazione effettiva restino
intatte e funzionanti. Non genera eventi di gesture: è una prova del
**limite** e del comportamento sicuro, non della funzionalità globale
delle gesture. Il collaudo del renderer sintetico esistente resta separato.

Passo successivo, da approvare separatamente: su Labwc compatibile,
integrazione opzionale di ext-workspace con configurazione privata e
stato verificato, con fallback esplicito sulle versioni precedenti; oppure
completamento del backend nativo multi-spazio. Solo dopo si può collegare
il modello di gesto esistente all'input appropriato, rispettando la
cancellazione, e provare davvero un touchpad fisico senza interferire con
la sessione predefinita.

Riferimenti tecnici ufficiali:

- [Labwc, configurazione spazi e input](https://labwc.github.io/labwc-config.5.html)
- [Labwc, note di rilascio 0.8.3](https://github.com/labwc/labwc/releases/tag/0.8.3)
- [Smithay 0.7.0, tipi eventi Winit](https://docs.rs/smithay/0.7.0/src/smithay/backend/winit/input.rs.html)
- [Smithay, backend libinput](https://docs.rs/smithay/0.7.0/smithay/backend/libinput/index.html)
