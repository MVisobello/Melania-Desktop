# Anteprima multimediale in Melania Files

Selezionare un singolo file audio o video nella cartella locale. Nel pannello
**Dettagli** compare **Riproduci anteprima**: la selezione non avvia il
decoder, che parte solo al clic. Il pannello offre pausa/ripresa, posizione
temporale e volume quando li supporta la traccia. Per un video viene mostrato
il fotogramma reale nello stesso pannello, senza nuovi riquadri o finestre.

Il cambio di selezione, navigazione, scheda o chiusura del pannello ferma la
riproduzione e annulla la lettura; tornando alla scheda non si avvia da sola.
Un'anteprima per processo alla volta. Le immagini e i testi esistenti, e
l'anteprima rapida delle cartelle, restano disponibili. Per JPEG viene mostrata
la risoluzione e, se presente nelle intestazioni EXIF, marca, modello e data
originale dello scatto. Per PNG viene mostrata la risoluzione. Non si leggono
coordinate GPS.

## Ambito e limiti

- File audio WAV, FLAC, MP3 e Ogg; video WebM, Matroska, MP4/M4V/MOV, Ogg
  Video e AVI, in base ai codec effettivamente installati. Il contenuto deve
  avere una firma coerente con il formato; playlist e URI non sono supportati.
  Nei contenitori ISO video sono richiesti campioni locali e riferimenti
  autonomi; riferimenti esterni e intestazioni compresse vengono rifiutati.
- Volume locale verificabile, file regolari, nessun collegamento simbolico
  lungo il percorso. I provider remoti, filesystem sconosciuti e mount non
  verificabili non sono sottoposti al decoder.
- Limite di **64 MiB per clip** per non consumare memoria senza controllo.
  Lettura per blocchi in un worker annullabile; lo snapshot anonimo Linux
  è sigillato e seekable. Non viene creato un file persistente e il decoder
  non riceve il percorso originale. La lettura non modifica l'originale.
  Se il clip supera il limite si può usare l'app predefinita già disponibile.
- Per i metadati fotografici vengono letti al massimo 1 MiB e un numero
  limitato di campi; non vengono inventati valori mancanti.
- Il backend opzionale GTK MediaFile/GStreamer e i codec del sistema sono
  necessari per l'effettiva riproduzione. Senza di essi l'interfaccia
  segnala l'errore e lascia disponibili gli altri comandi.
- Non è un decoder sandboxato: utilizzare media attendibili e pacchetti
  multimediali aggiornati. Non si afferma il supporto di ogni codec o
  l'isolamento del decoder a livello di processo.

Il collaudo grafico usa un file WAV PCM silenzioso, un video di barre colore,
una foto JPEG con EXIF sintetico e un dispositivo audio virtuale privato;
controlla avanzamento reale, pausa, seek, volume, cambio selezione/scheda
e colori dei pixel video nella texture effettivamente mostrata.
