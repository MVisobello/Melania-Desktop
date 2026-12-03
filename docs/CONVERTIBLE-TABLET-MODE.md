# Modalità tablet sui dispositivi convertibili

Compito esistente: [#25](https://github.com/MVisobello/Melania-Desktop/issues/25).

## Cosa fa questo passaggio

La pagina Schermo rileva separatamente accelerometro, touchscreen e
interruttore Linux `SW_TABLET_MODE`. Touch e interruttore devono essere
associati alla sessione grafica corrente; il sensore da solo non basta.
Il rilevamento è in sola lettura. Non rileva ancora lo stato live della
cerniera, non toglie l'input e non attiva la rotazione.

## Integrazione e collaudo

- Usare gli eventi del compositore e la gestione dei dispositivi interni
  di libinput. Non disabilitare globalmente tastiere, mouse o touchpad
  USB/Bluetooth e non accedere alle periferiche con privilegi aggiuntivi.
- Una schermata ribaltata su una macchina supportata attiva il tablet;
  ritornando in modalità portatile, tastiera e touchpad interni devono
  tornare utilizzabili. Verificare anche la tastiera esterna e la
  tastiera a schermo nei campi di testo.
- Mostrare il toggle di autorotazione in Schermo e nei controlli rapidi
  solo se sono disponibili accelerometro, touchscreen associato al display
  interno e trasformazioni effettive del backend. Il toggle interrompe
  l'autorotazione, non la modalità tablet. Ignorare le letture di
  orientamento sconosciute e non ruotare i monitor esterni.
- Trasformare insieme output e coordinate touch; verificare i quattro
  angoli a 0°, 90°, 180° e 270°, anche con scaling HiDPI. Se il backend
  non supporta la trasformazione coerente, non esporre il toggle.
- Una modifica manuale da Schermo conserva la conferma di 50 secondi.
  Evitare che la rotazione automatica alteri il display mentre il conto
  alla rovescia di una modifica manuale è attivo.

L'accettazione finale richiede una sessione su un 2-in-1 reale. Le prove
di inventario non certificano la disattivazione della tastiera su hardware.

## Stato live nel compositore nativo sperimentale

Il bridge Smithay osserva gli eventi tablet mode del contesto libinput già
autorizzato. Il cambio di postura richiede un touchscreen attivo e viene
annullato se spariscono i dispositivi o il seat va in pausa. Non si presume
la postura iniziale se libinput non ha ancora emesso un evento. Il log
diagnostico non costituisce un servizio tablet per Labwc, né dimostra che
la rotazione o la tastiera a schermo siano operative.

## Lettura dell'orientamento

Per un convertibile rilevato con accelerometro, la pagina Schermo può
leggere una posizione effettiva da iio-sensor-proxy. La richiesta e il
rilascio del sensore usano la stessa connessione D-Bus, che viene chiusa
dopo il campione. Valori mancanti o indefiniti non fanno ruotare il
display. È una lettura diagnostica: non costituisce ancora una
sottoscrizione continua, né esegue cambiamenti allo schermo.

## Preparazione della trasformazione immagine/tocco

Il compositore può costruire una sola mappa per rotazione dell'immagine e
conversione inversa dei tocchi. Servono un pannello interno, un touchscreen
associato e lo stesso identificativo della configurazione video corrente.
La mappa non si prepara in modalità portatile, con blocco attivo o durante
una conferma manuale. Un test matematico dei quattro angoli non sostituisce
una prova di commit simultaneo e hit-test su hardware: il toggle resta
non disponibile finché non è operativo il backend.
