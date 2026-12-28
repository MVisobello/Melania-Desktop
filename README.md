<div align="center">

<img src="branding/icons/approved/melania-start.svg" width="100" alt="Logo Melania Desktop">

# Melania Desktop

**Un ambiente desktop per Linux, progettato per rendere il lavoro quotidiano semplice, elegante e leggero.**

Rust · GTK 4 · Wayland · Smithay

[Funzionalità](#funzionalità) · [Interfaccia](#interfaccia) · [Come provarlo](#come-provarlo) · [Sviluppo](#sviluppo)

</div>

![La scrivania Melania Desktop in esecuzione](docs/screenshots/desktop.webp)

Melania Desktop unisce un'identità visiva riconoscibile, strumenti integrati e
un'architettura modulare. La scrivania, il pannello, il menu Start, Melania Files,
le impostazioni e il compositore sono componenti reali dello stesso progetto.
L'obiettivo è un ambiente coerente, personalizzabile e reattivo, con particolare
attenzione alla sicurezza delle operazioni, alla leggibilità e al consumo delle
risorse.

## Funzionalità

### Scrivania e Start
- Menu Start a due colonne, categorie, preferiti, ricerca di applicazioni,
  cartelle e impostazioni.
- Ricerca facoltativa dei nomi di file e cartelle nelle aree personali
  selezionate: indice locale temporaneo, disattivato inizialmente, senza
  lettura dei contenuti né trasmissione di dati.
- Barra delle applicazioni con collegamenti fissati, riordino, gruppi,
  indicatori di attività e anteprime delle finestre dove supportate.
- Scrivania personalizzabile con sfondi, icone, Cestino recuperabile e
  operazioni di trascinamento.
- Spazi di lavoro virtuali, gestione delle finestre, notifiche e calendario.
- Temi Light, Dark e Aero, intensità delle superfici traslucide, contrasto
  elevato e pacchetto di icone Melania.

### Melania Files
- Navigazione a schede, preferiti, cronologia di navigazione e ricerca.
- Viste a icone in tre dimensioni, elenco e dettagli; ordinamento e memoria
  delle preferenze e della posizione di scorrimento per cartella.
- Raggruppamento per tipo e cronologia locale facoltativa dei file aperti.
- Navigazione degli archivi ZIP, estrazione di una selezione o dell’intero
  archivio e compressione di file e cartelle.
- Pannello dettagli e anteprima rapida delle cartelle.
- Cassetto temporaneo per raccogliere riferimenti da cartelle diverse,
  copiarli o spostarli con una conferma esplicita.
- Comandi diretti per creazione, copia, taglia, incolla, rinomina,
  Cestino, proprietà, aggiornamento e apertura del terminale.
- Trasferimenti locali con revisione dei conflitti prima delle operazioni:
  salta, mantieni entrambe le versioni o scegli un nuovo nome.
- Annulla e Ripristina per copie, spostamenti e rinomine locali supportati,
  con verifica delle identità e delle modifiche ai file. Cronologia temporanea
  e limitata; nessuna sovrascrittura involontaria.
- Trasferimenti annullabili in corso e trascinamento conservativo.
- Integrazione GIO/GVfs per volumi, percorsi di rete e anteprime supportate.

### Impostazioni e componenti di sistema
- Pagine organizzate per categorie con ricerca.
- Aspetto, icone, scrivania, pannello, notifiche, spazi di lavoro e
  accessibilità.
- Controlli e informazioni hardware tramite servizi di sistema disponibili,
  senza simulare operazioni non supportate.
- Preferenze locali, salvataggio persistente e ripristino esplicito.

## Interfaccia

| Menu Start | Melania Files |
| :---: | :---: |
| ![Menu Start Melania](docs/screenshots/start.webp) | ![Melania Files](docs/screenshots/files.webp) |
| **Ricerca locale dei file** | **Raggruppamento per tipo** |
| ![Risultato della ricerca locale](docs/screenshots/search.webp) | ![Raggruppamento per tipo in Melania Files](docs/screenshots/groups.webp) |

*Schermate dell'applicazione in esecuzione durante i collaudi, con file di prova.*

## Stato del progetto

Melania Desktop è in sviluppo attivo. I componenti Rust e GTK sono compilati
e verificati automaticamente, con prove di integrazione grafica reali in
Wayland e in macchine virtuali.

La modalità annidata e la sessione indipendente con backend labwc sono
disponibili per le prove. Il compositore nativo Melania ha superato una
matrice estesa di verifiche in macchina virtuale, comprese quelle di
rendering, gestione degli schermi, applicazioni X11 e sospensione/ripresa.
Il collaudo su hardware fisico rimane necessario prima di adottarlo come
sessione predefinita. Il backend già verificato resta l'opzione di sicurezza.

Non si tratta ancora di una release stabile destinata alla sostituzione
della sessione principale.

## Come provarlo

Servono un ambiente grafico Linux funzionante, Rust/Cargo, GTK 4 e le
dipendenze Wayland del progetto. Consultare le istruzioni tecniche prima
di installare componenti o modificare la sessione di accesso.

Dalla directory del repository, dopo la preparazione delle dipendenze:

```sh
cargo check --workspace
cargo test --workspace
bash scripts/melania-session --nested
```

Per una prova con rendering software, utile per alcune macchine virtuali:

```sh
bash scripts/melania-session --nested-software
```

La modalità annidata non sostituisce la sessione grafica in uso.

- [Preparazione e sessione indipendente](docs/SESSIONE-LABWC-MELANIA.md)
- [Guida alla compilazione e ai controlli](docs/BUILD-VALIDATION.md)
- [Collaudo nativo e prerequisiti hardware](docs/NATIVE-PHYSICAL-PREFLIGHT.md)
- [Ricerca locale dei file](docs/START-FILE-SEARCH.md)

## Sviluppo

Il progetto è modulare: ogni componente ha responsabilità distinte e
comunica tramite interfacce definite, con un nucleo Rust testabile.

| Componente | Responsabilità |
| --- | --- |
| `melania-panel` | Menu, barra applicazioni e controlli rapidi |
| `melania-desktop-surface` | Scrivania, sfondi e icone |
| `melania-files` | Gestore file |
| `melania-settings` | Impostazioni |
| `melania-compositor` | Compositore Wayland annidato |
| `melania-native` | Sviluppo e collaudo del compositore nativo |
| `melania-transfer` | Trasferimenti locali sicuri |
| `melania-config` | Preferenze e configurazione |

Le [Actions](https://github.com/MVisobello/Melania-Desktop/actions) pubblicano
i risultati delle verifiche. La [roadmap](docs/ROADMAP.md) e le note tecniche
distinguono le funzionalità disponibili, le prove sperimentali e gli
obiettivi ancora da completare.

Le librerie e i componenti esterni mantengono le rispettive licenze;
le applicazioni installate mantengono le proprie icone e identità.
