# Collaudo fisico finale Melania (procedura di preparazione, non rilascio)

**Stato:** questa procedura prepara un singolo collaudo reale del candidato isolato.
Non comprova da sola funzionamento su hardware reale e non va usata finché la
matrice VM e il pacchetto della stessa revisione non sono stati completati. Labwc
rimane la sessione normale; il pacchetto non registra né seleziona sessioni.

## Prima della prova

- Utilizzare una macchina di prova amd64 Debian/Mint con sessione Labwc già
  funzionante e un gestore accessi che supporti realmente le sessioni Wayland
  locali. Preferire un'installazione di prova distinta, con file salvati.
  Non cambiare display manager, sessione di default, driver o configurazione
  globale per questa prova. Se il gestore esistente non supporta l'accesso
  Wayland autenticato, fermarsi: non aggirare logind con un terminale annidato.
- Avere tastiera locale, secondo monitor con proprio cavo (se disponibile),
  e un modo indipendente per entrare come amministratore da un altro terminale
  o un computer fidato. Non è richiesta la condivisione di password.
- Confrontare Labwc e il candidato sullo stesso avvio/kernel, scheda,
  monitor, modalità, disposizione, scala, luminosità, alimentazione e carico.
  Prima raccogliere l'inventario senza accesso GPU esclusivo:

  ```sh
  python3 native-physical-preflight.py --output inventory.json
  sha256sum -c SHA256SUMS
  cat BUILD
  ```

  Controllare che la revisione del pacchetto corrisponda esattamente a quella
  consegnata dopo i collaudi. L'inventario non dimostra l'acquisizione DRM.

## Installazione ed accesso esclusivamente opt-in

I tre pacchetti sono vincolati alla stessa versione completa
`0.1~vm2+g<commit>+physical1`. Non installare pacchetti di revisioni diverse
o quelli delle vecchie VM. Su un sistema di prova verificare prima che non
esistano pacchetti diagnostici omonimi da preservare; esaminare la simulazione:

```sh
sudo apt install --simulate ./melania-native-diagnostic_*.deb ./melania-native-lock-support_*.deb ./melania-packaged-preview-fixture_*.deb
```

Solo se la simulazione propone i tre pacchetti della revisione prevista,
dipendenze compatibili e nessuna rimozione inattesa, procedere manualmente:

```sh
sudo apt install ./melania-native-diagnostic_*.deb ./melania-native-lock-support_*.deb ./melania-packaged-preview-fixture_*.deb
/usr/bin/python3 -I /usr/lib/melania-native-diagnostic/native-physical-permit.py verify-package
```

Nessun servizio o default è installato automaticamente. Se il gestore accessi
Wayland già in uso riconosce le voci di `/usr/share/wayland-sessions`, creare
**una voce di prova separata** solo su autorizzazione al collaudo hardware e
solo se il file non esiste già. Non sovrascrivere una voce precedente.

```ini
[Desktop Entry]
Name=Melania - collaudo fisico (opt-in)
Comment=Solo candidato di prova, non sessione predefinita
Exec=/usr/lib/melania-native-diagnostic/physical-test-session
Type=Application
DesktopNames=Melania
```

Salvare esclusivamente come
`/usr/share/wayland-sessions/melania-physical-candidate-test.desktop`.
Terminare la sessione normale, scegliere esplicitamente la voce di prova una
volta e autenticarsi come utente non root. Il wrapper non apre il DRM senza
permesso: attende al massimo 120 s. Da un terminale amministrativo
indipendente, usare `loginctl list-sessions` e verificare la nuova sessione
locale Wayland attiva, non quella Labwc, non una sessione remota.

```sh
loginctl show-session "$SID" -p Id -p User -p Class -p Type -p Active -p Remote -p Seat -p VTNr
sudo /usr/lib/melania-native-diagnostic/native-physical-permit.py grant --session "$SID"
```

Il permesso è vincolato a boot, UID, seat, sessione, VT e commit; non può
essere riutilizzato da un accesso successivo. Il wrapper verifica nuovamente
i pacchetti e avvia il candidato solo sul VT autenticato. Alla prima schermata
controllare che desktop, barra, input e app funzionino. Il log separato,
privato, è in `$XDG_STATE_HOME/melania-physical-candidate` o
`~/.local/state/melania-physical-candidate`. Non inviare log di tutto il
sistema, password, file utente o dati estranei alla prova.

## Matrice della prova reale unica

Annotare ciascun esito con data/ora, connettore e modalità effettiva; un
risultato mancato o non eseguibile rimane esplicitamente non collaudato.

1. Uno e due monitor reali (in accessi separati dello stesso collaudo, se
   necessario), effettivo driver DRM/GBM/KMS e rendering prolungato, più app
   simultanee. Il primo candidato ammette una o due rotte originali distinte
   sulla stessa scheda, non un numero o GPU arbitrario. Se la porta USB-C DP
   del MiniBook è disponibile, controllarne il connettore effettivo.
2. Layout indipendente, risoluzione e frequenza negoziate; provare 100/125/150%
   dove disponibili, eventuale 175% e rotazione per il pannello portrait.
   Verificare finestra, popup, puntatore/touch, nitidezza, barra e desktop.
   Confermare un cambio, annullarne un altro, lasciare scadere il terzo a 50 s;
   accertare actual ritorno delle modalità, non solo il valore nelle impostazioni.
3. Aprire un'app X11 reale (ad es. xterm) e due app Wayland, digitare testo,
   copiare/incollare e ridimensionare; spostare finestre tra le due uscite.
4. Blocco reale, password errata poi corretta digitata personalmente, nessuna
   esposizione delle app prima dello sblocco. Sospensione reale dal desktop
   e da blocco se supportata; registrare `/sys/power/mem_sleep`, conferma
   di ingresso/uscita dal sonno e continuità app/input/output. Non confondere
   cambio VT con sospensione, o s2idle con S3. Provare scala/orientamento
   confermati conservati. La risoluzione/frequenza confermata dopo S3 si prova
   solo se la revisione finale ha superato specifico gate VM e ammissione.
5. Con entrambi i monitor attivi, scollegare e ricollegare uno alla volta
   (anche durante un'anteprima di geometria). Aprire app e verificare il
   monitor superstite e il ritorno della barra. Ripristinare la coorte prima
   di blocco/sospensione: non è stata validata la sospensione con una rotta
   mancante. Se la sessione perde autorità o si chiude, annotare il risultato.
   Non forzare reset GPU, scritture sysfs o reset di driver non documentati.
   Un errore GPU naturale può essere documentato; un reset non verificato
   resta una prova pendente, non passato per analogia con la VM.
6. Ritorno normale a Labwc (nuova autenticazione, app, seconda uscita, logout).
   Non lasciare il candidato come scelta predefinita.

## Misure comparabili su hardware (stesso carico e durata)

Usare il PID **esatto** del compositor, non un PID di wrapper. Verificare
l'eseguibile con `readlink /proc/$PID/exe`. Per ciascuna sessione registrare
almeno tre catture idle e tre sotto carico (60 campioni di 1 secondo). Prima
di ciascuna cattura lasciare stabilizzare la sessione. Non modificare la
frequenza, il profilo energetico o la modalità monitor tra i campioni.

Esempio per idle (il label è `labwc` o `melania-native`):

```sh
python3 native-session-measure.py --pid "$PID" --label "$LABEL" --phase idle --samples 60 --interval 1 --output "$LABEL-idle-1.json"
```

Carico controllato: stesso eseguibile Wayland SHM, due finestre 640×480,
animazione deterministica a 30 callback/s massimo, 90 secondi. Eseguire
nella sessione locale con il socket Wayland effettivo, non in un server
annidato. Mantenere entrambe le finestre effettivamente visibili, stesse
posizioni, e nessun'altra attività variabile durante il campione.

```sh
timeout 105s ./melania-physical-workload 90 30 "$LABEL-load-1-a.csv" &
A=$!
timeout 105s ./melania-physical-workload 90 30 "$LABEL-load-1-b.csv" &
B=$!
sleep 8
python3 native-session-measure.py --pid "$PID" --label "$LABEL" --phase load --samples 60 --interval 1 --output "$LABEL-load-1.json"
wait "$A" && wait "$B"
python3 native-physical-workload-metrics.py --capture "$LABEL-load-1.json" --clients "$LABEL-load-1-a.csv" "$LABEL-load-1-b.csv" --output "$LABEL-load-1-cadence.json"
```

Ripetere con nomi 2 e 3. L'analisi di callback è una metrica di cadenza
applicativa comparabile, **non** presentazione fisica o latenza input. La
presentazione DRM è separata: dopo logout del candidato il log della stessa
acquisizione contiene eventuali timestamp kernel monotonic per CRTC.
Usare solo trace completi (nessuna perdita, acquisizione esatta, stesso output,
effettivo intervallo di misura):

```sh
python3 native-physical-pacing.py --capture melania-native-load-1-cadence.json --log "$CANDIDATE_LOG" --epoch "$EPOCH" --connector "$CONNECTOR" --crtc "$CRTC" --output melania-native-load-1-pacing.json
```

Se non si dispone di una raccolta Labwc realmente equivalente di page-flip
DRM, la comparazione della presentazione fisica rimane null. Non sostituirla
con callback, refresh nominale o dati QEMU. Se mancano contatori DRM GPU o
vi sono reset/variazioni, il confronto GPU rimane null, non zero. Il
comparatore tratta separatamente cadenza applicativa e misure page-flip;
CPU/RAM del processo non sono l'intero consumo del desktop.

```sh
# Selezionare esattamente un JSON finale per ogni run, non originale+arricchito.
python3 native-session-compare.py <12-catture-esatte> --output confronto.json
```

## Uscita e ripristino

Chiudere le app e terminare la sessione di prova. Da terminale amministrativo
revocare il permesso (non termina un processo in esecuzione):

```sh
sudo /usr/lib/melania-native-diagnostic/native-physical-permit.py revoke
```

Se si blocca il desktop, usare terminale/SSH indipendente per identificare la
sessione di prova esatta e terminare **solo quella**; non riavviare servizi
globali né usare comandi di kill per nome indiscriminati. Rientrare in Labwc.
Rimuovere soltanto la voce di prova creata appositamente, se si decide di
rimuoverla. Simulare la rimozione dei tre pacchetti prima di procedere; non
rimuovere altri pacchetti o driver. Conservare inventario, esiti e log del
candidato fino all'analisi, ma non pubblicarli prima di controllare che
contengano solo informazioni della prova.

**Esito:** il collaudo non è completo senza dimostrazione di hardware reale
e validazione dei risultati; la scelta predefinita rimane Labwc. I miglioramenti
successivi delle impostazioni, dei desktop virtuali e di Melania Files sono
una fase distinta.
