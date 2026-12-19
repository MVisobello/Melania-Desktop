# Collaudo finale del compositore nativo (bozza, non ancora da eseguire)

Avviare il collaudo solo dopo che i pacchetti candidati sono stati verificati con un
accesso nativo normale su Debian e Mint in VM. Registrare commit, build, checksum,
distribuzione, kernel, driver, modello GPU, modalità di sospensione effettiva e
monitor (connettore, risoluzione, frequenza, orientamento, scala). Non identificare
l'hardware tramite seriali EDID. Non cambiare la sessione predefinita e non governare
il PC da remoto. L'operatore sceglie la sessione nativa dal selettore di accesso.
Tenere disponibile Labwc e verificare in apertura che consenta di tornare al desktop.

## Una sessione di prova, con due accessi separati

1. **Riferimento Labwc.** Accedere normalmente, aprire gli stessi due client di
   riferimento (uno Wayland e uno X11 se supportato), disporli nello stesso
   modo e rilevare le misure sotto. Uscire senza cambiare impostazioni di sistema.
2. **Accesso nativo e GPU.** Selezionare Melania, accedere e confermare la prima
   immagine del pannello e del desktop. Distinguere il renderer hardware dal
   software: riscontro del driver sul nodo DRM effettivo e frame presentati
   durante il carico, non basta che un processo apra il nodo. Sessione attiva
   almeno 20 minuti; nessun blocco, rendering attivo su entrambi i monitor,
   finestre Wayland/X11 ancora utilizzabili.
3. **Due monitor.** Sul monitor esterno cambiare frequenza e risoluzione senza
   modificare il pannello interno. Confrontare 100% e una scala frazionaria
   effettivamente supportata, spostare entrambi i client fra schermi e provare
   puntatore, click, popup e nitidezza. Se il pannello interno è ruotato
   fisicamente, verificare separatamente greeter, desktop, blocco e coordinate
   del touch. Non inferire la capacità di rotazione dalla marca del portatile.
4. **Transazioni.** Provare Mantieni, Ripristina e mancata conferma; cronometrare i
   50 secondi. Poi iniziare un'altra anteprima su un'uscita esterna e scollegarla
   prima di confermare. Il pannello rimasto deve continuare a funzionare e una
   conferma vecchia non deve cambiare il nuovo layout. Ricollegare e riprovare
   input e app. Non scollegare il solo schermo utile per recuperare.
5. **Lock, sospensione e ritorno.** Verificare che un tentativo sbagliato non sblocchi
   e che quello corretto ripristini input e app. Prima della sospensione leggere
   `/sys/power/mem_sleep` e annotare lo stato tra parentesi quadre, senza scriverci.
   Sospendere dal desktop; riprendere, sbloccare e verificare gli stessi client
   e contenuti sui due monitor. Provare copia/incolla X11→Wayland e viceversa.
   Annotare anche l'esito con USB-C/DisplayPort se è la connessione effettiva.
   Non forzare reset GPU o errori kernel sul PC dell'operatore: un test di
   hotplug non è prova di ripresa da reset GPU.
6. **Rientro sicuro.** Uscire da Melania, rientrare dal greeter in una nuova
   sessione Labwc e aprire un'app. Se lo schermo non riprende o l'input non torna,
   non continuare con misure o cambi di modalità. Uscire dalla sessione
   sperimentale usando il percorso di recupero concordato, senza ripristinare
   forzatamente tutto il sistema. Le istruzioni esatte di rimozione dipendono
   dai pacchetti candidati e vanno scritte quando questi sono congelati.

## Misure comparabili (CPU, memoria e GPU)

- Stesso PC, driver, monitor, alimentazione, modalità video e client. Chiudere
  aggiornamenti e attività estranee; annotare temperatura/carica se causano
  variazioni. Identificare solo i PID di compositor, servizi Melania/Labwc
  equivalenti e XWayland della rispettiva sessione. Misurare separatamente i
  client; non miscelare il loro carico con quello del compositore.
- Per ogni sessione: tre finestre da 60 secondi a riposo e tre con lo stesso
  carico, dopo 30 secondi di riscaldamento. Tenere un carico Wayland/X11
  identico e a frequenza fissata; annotare frame presentati e intervalli, non
  dedurre la fluidità dalla media della CPU. Se la workload o l'insieme dei
  processi cambiano, scartare e ripetere la finestra, non mediare insieme prove
  diverse.
- CPU: differenza dei tick utime+stime di ogni PID, divisi per CLK_TCK e per
  il tempo effettivo; 100% = un core. Controllare anche lo starttime per
  escludere riuso PID o riavvio del processo. Memoria: PSS da smaps_rollup se
  accessibile, campionata a intervalli regolari; non chiamare PSS una misura
  RSS. Conservare mediana e picco. Fonte: [documentazione procfs del kernel](https://docs.kernel.org/filesystems/proc.html).
- GPU: usare contatori leggibili dal driver, non supporre che ogni GPU
  esporti gli stessi valori. Se il driver fornisce `drm-engine-*` in fdinfo,
  usare delta sull'intervallo e distinguere i motori; evitare doppi conteggi
  per descrittori dello stesso client. Se non ci sono, dichiarare la misura
  non disponibile; non usare un valore nullo al suo posto. Fonte:
  [documentazione DRM fdinfo del kernel](https://docs.kernel.org/gpu/drm-usage-stats.html).
- Labwc è il riferimento operativo sullo stesso hardware, non una misura
  prima/dopo dell'ottimizzazione di Melania. Per quantificare la relativa
  ottimizzazione Melania serve, se installabile senza rischi, lo stesso test
  su una build Melania precedente identificata. Indicare distintamente
  confronto tra compositori e confronto tra build.

Conservare risultati, esiti negativo/positivo, log pertinenti all'intervallo del
test (non il journal integrale, né credenziali), e una breve descrizione di come si
è rientrati in Labwc. Nessuna certificazione su hardware finché le prove non sono
state realmente eseguite.
