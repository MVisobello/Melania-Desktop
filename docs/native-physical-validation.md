# Collaudo fisico finale di Melania Native — preparazione

**Non è ancora una procedura d'installazione.** Il candidato sperimentale corrente resta limitato alla VM; non rimuovere i controlli DMI/seat/PAM né forzare l'avvio su hardware reale. Questa checklist organizza l'unico collaudo fisico che verrà proposto dopo il superamento della matrice integrata e la preparazione del pacchetto opt-in. Labwc deve rimanere la sessione predefinita e il percorso di recupero.

## Inventario iniziale (sola lettura)

Lo script `scripts/native-physical-preflight.py` non avvia il compositore, non richiede privilegi, non apre o modifica i device DRM, non cambia risoluzioni, non modifica impostazioni di sospensione e non raccoglie EDID, seriali, nomi utente o log indiscriminati. Per identificare il compositore usare il PID esatto e di proprietà dell'utente autenticato. Eseguire, quando sarà il momento, dalla sessione Labwc:

```sh
python3 scripts/native-physical-preflight.py --pid PID_LABWC --output hardware-labwc.json
```

Dopo l'accesso nel candidato nativo autorizzato ripetere con il PID del nuovo processo e un nome di file diverso. Sono riportati kernel, modello della macchina, CPU/RAM, driver e card DRM visibili, stato connettori e risoluzioni annunciate, sessione locale attiva, stati di sospensione disponibili. Le modalità annunciate non provano il modo corrente o la frequenza: acquisire anche le ricevute KMS del candidato e, con i due monitor, verificare direttamente la modalità e la frequenza effettive. Una rilevazione di VM non vale come collaudo fisico; l'assenza di una rilevazione non costituisce da sola una prova fisica.

## Condizioni per consegnare il candidato

- Stessa revisione sorgente per la matrice essenziale sul pacchetto integrato; distinguere la compilazione dal collaudo con ricevute KMS e client originali.
- Pacchetto sperimentale separato con autenticazione reale dell'utente locale, verifica id/seat/VT corrente, accesso DRM tramite logind/libseat, policy esplicita sul lock/sleep e rilascio/recupero sicuro. Le entry VM e i marker artificiali devono restare distinti dagli entry point fisici; nessun errore artificiale deve essere attivabile sulla macchina reale.
- Verificare che il selettore del display manager mantenga Labwc predefinito, che la rimozione del candidato non rimuova Labwc e che la procedura di accesso/uscita non introduca riutilizzo di autorizzazione, buffer o socket obsoleti. Conservare il pacchetto e il comando di ripristino esatto per la distribuzione verificata.
- Preparare l'avvio fisico soltanto dopo questi gate. Non usare opzioni per aggirare DRM, PAM o controlli di sicurezza.

## Preparazione del permesso opt-in (non ancora un'istruzione di avvio)

Il controllo di ammissione fisica osservazionale richiede un permesso esplicito, root-owned e legato al boot, all'UID non root, al seat e al commit del pacchetto installato. Lo script `scripts/native-physical-permit.py` prepara o revoca **soltanto** quel permesso, senza registrare la sessione, senza avviare il compositore, aprire DRM o modificare Labwc. La preparazione sarà documentata nel pacchetto finale; **non eseguire grant durante questa fase di sviluppo**. È stata verificata con prove sintetiche, non su hardware.

Il futuro procedimento richiederà all'amministratore di scegliere esplicitamente un accesso locale realmente attivo, verificato con logind e console; lo script ricontrolla identità, boot e revisione prima della pubblicazione atomica e non sovrascrive un permesso esistente. La revoca rimuove solo il permesso, non termina un processo già in esecuzione. Resta obbligatoria la verifica dal processo nativo del proprio accesso locale, del file eseguibile installato, di PAM, shell e bus utente, e poi dell'autorità DRM acquisita. Nessun permesso amministrativo equivale a prova di rendering o autenticazione.

## Sequenza del collaudo unico (da completare prima di consegnare la build)

| Fase | Cosa verificare | Evidenza minima |
|---|---|---|
| Baseline Labwc | Identica macchina, monitor, kernel, driver, risoluzioni/frequenze, alimentazione e carico | Inventario + misure a riposo e sotto carico |
| Accesso nativo | Sessione autentica, compositore e UI integri, uscita indipendente, due app Wayland | PID/seat, KMS/presentazioni effettive, nessuna perdita finestra |
| Monitor e DPI | Due monitor veri; mode/rate indipendenti, scala frazionaria, coordinate, popup, spostamento finestre, orientamento interno/esterno | Stato effettivo e comportamento visibile; Mantieni, Ripristina e scadenza 50s |
| Hotplug | Scollegare/rientrare un monitor a sessione stabile e durante anteprima, a turno primario/secondario | Invalidation vecchia scelta; ruolo originale, nuova configurazione, ripresa frame e input |
| App X11 | Applicazione X11 reale, stessa finestra dopo cambio monitor/scale, input, clipboard in entrambe le direzioni, resize | Identità XID e attività realmente ripresa |
| Blocco e sospensione | Bloccare, verificare schermata protetta e accesso; sospendere e risvegliare; controllare input e output, ripresa Wayland e X11 | Stato di sonno effettivo e log di ripresa; nessun pixel/input non autorizzato |
| GPU | Render continuo e app preservate; documentare eventuale reale `EGL_CONTEXT_LOST` o revoca driver | Ricevute effettive, nessuna dichiarazione su un errore mai osservato. Non resettare il driver/dispositivo a forza |
| Prestazioni | Protocollo [misure ripetibili](native-session-measure.md), stesse condizioni e temporizzazioni | JSON di processi esatti, pacing da presentazioni reali; confronto di tre ripetizioni tramite native-session-compare.py; valori assenti marcati null |
| Ritorno | Uscire dalla sessione sperimentale e accedere a Labwc di nuovo | Sessione distinta autenticata e operativa, default invariato |

Stop: opacità del lock, schermata nera senza recupero, perdita di input o GPU non resa disponibile, blocco di sistema, impossibilità di tornare a Labwc. Non provocare guasti fisici in modo distruttivo e non aggirare un gate per continuare; annotare la fase e mettere in sicurezza la macchina secondo le istruzioni della build finale. Non trasmettere password, cookie, chiavi o log completi non revisionati. Le prove non osservabili rimangono aperte, non vengono considerate superate.
