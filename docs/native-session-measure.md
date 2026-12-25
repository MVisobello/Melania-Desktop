# Confronto ripetibile: Labwc e Melania Native

Questo strumento di sola lettura **non** avvia/disattiva il compositore, non modifica impostazioni DRM, non abilita la profilazione del driver e non sostituisce le prove su GPU fisica. È una preparazione al collaudo conclusivo. Eseguirlo dalla sessione dell'utente dopo avere verificato che il compositore è quello previsto. Usare Python 3.9 o successivo, senza `sudo`.

## Protocollo

1. Sulla medesima macchina e con il medesimo kernel/driver, usare gli stessi monitor, modalità, frequenze, scale, alimentazione, applicazioni in background e impostazioni. Annotare questi dati e il commit/build prima di ciascuna serie; attendere 60 secondi dopo il login. Non confrontare una sessione su VM con una sessione su GPU fisica.
2. Identificare il PID **esatto** del processo del compositore con `ps -eo pid,comm`. Verificare che sia il processo effettivo, non il launcher. Il report riporta il nome del binario e invalida il campionamento se il PID viene riutilizzato.
3. Per ciascun compositore, ripetere almeno tre volte 60 campioni a intervalli di un secondo, prima a riposo e poi riproducendo lo stesso carico per l'intera durata. Per il carico conservare la stessa combinazione di applicazioni, dimensioni/posizioni e intervallo di presentazione; registrare il carico esatto insieme ai report. Non misurare contemporaneamente altri benchmark. Alternare l'ordine delle sessioni tra le ripetizioni per ridurre effetti termici/cache.

Esempio (sostituire il PID esplicitamente; usare un file nuovo per ogni prova):

```sh
python3 scripts/native-session-measure.py --pid 1234 --label labwc \
  --phase idle --samples 60 --interval 1 --output labwc-idle-01.json
python3 scripts/native-session-measure.py --pid 1234 --label labwc \
  --phase load --samples 60 --interval 1 --output labwc-load-01.json
# Dopo login nel candidato Melania Native e identificazione del nuovo PID:
python3 scripts/native-session-measure.py --pid 5678 --label melania-native \
  --phase idle --samples 60 --interval 1 --output native-idle-01.json
python3 scripts/native-session-measure.py --pid 5678 --label melania-native \
  --phase load --samples 60 --interval 1 --output native-load-01.json
```

Il campionamento CPU è espresso come percentuale equivalente di un core, quindi può superare 100%. RSS e PSS sono memoria del processo in KiB; PSS è disponibile soltanto quando il kernel la espone. Il valore GPU è il tempo occupato del singolo motore equivalente rispetto al tempo di parete, ricavato dai contatori DRM `fdinfo` visibili e deduplicati per client/dispositivo; non è la percentuale dell'intera GPU. I gruppi di motori o client paralleli possono produrre valori sopra 100%. I contatori mancanti, i client cambiati o le regressioni sono indicati come `null`, non convertiti in zero. Variazioni nell'insieme dei contatori rendono la sintesi GPU indisponibile. Riferimento: [documentazione Linux DRM client usage stats](https://docs.kernel.org/gpu/drm-usage-stats.html).

Per misurare il frame pacing, passare `--frames FILE` soltanto se esiste una traccia indipendente di **effettive presentazioni** (una riga per timestamp CLOCK_MONOTONIC in ns, nello stesso intervallo del report, non semplici richieste di frame). Il p95 degli intervalli non equivale a una misura di latenza di input. Senza questa evidenza il risultato è `null`: il benchmark non dichiara verificata la fluidità a partire dai soli contatori CPU/GPU. È necessario raccogliere anche gli eventi di presentazione reale; senza di essi il criterio frame pacing rimane aperto.

Confrontare mediane delle tre ripetizioni, media CPU pesata sul tempo reale, memoria, variabilità e pacing. Non dichiarare una riduzione del consumo GPU o un miglioramento prestazionale se il driver non espone contatori comparabili. Conservare file JSON originali e log del collaudo.

## Confronto automatico dei report

Dopo aver raccolto almeno tre ripetizioni per ciascuna delle quattro combinazioni (due compositori × riposo/carico), verificare prima l'inventario fisico e il carico annotato. Poi usare:

```sh
python3 scripts/native-session-compare.py labwc-idle-*.json labwc-load-*.json \\
  native-idle-*.json native-load-*.json --output confronto.json
```

Il confronto rifiuta gruppi incompleti o duplicati, binari etichettati erroneamente, kernel/numero di CPU o protocolli di campionamento diversi. Riporta per ciascuna fase mediana, minimo e massimo fra ripetizioni e differenza Melania−Labwc; se il denominatore è zero, la differenza percentuale resta nulla. I contatori GPU sono confrontati soltanto quando tutti i campioni hanno la stessa famiglia di motori e nessun intervallo mancante; il pacing resta non confrontabile quando manca una traccia reale. L'identità fisica della macchina, il carico realmente replicato e la qualità della traccia di presentazione devono comunque essere confermati: il confronto è del solo **processo compositor**, non dell'intera sessione o di XWayland. Non costituisce un certificato di accelerazione hardware.
