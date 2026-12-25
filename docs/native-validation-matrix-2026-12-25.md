# Melania Native — registro verifiche in VM (25 dicembre 2026)

> Documento tecnico di collaudo, non dichiarazione di rilascio. Le prove sono state eseguite su revisioni sperimentali distinte. Occorre ripetere la matrice essenziale sullo stesso pacchetto integrato prima di proporre il collaudo fisico; Labwc rimane predefinito.

## Criterio di prova

Un test DRM/KMS è positivo solo quando dispone del commit effettivamente eseguito, delle ricevute kernel dei CRTC, della verifica indipendente della pubblicazione al client, e del completamento dell'azione prevista. Per la sessione installata si richiedono anche rilascio ordinato DRM, sessione nativa realmente autenticata, nuovo accesso Labwc e uscita del guest con codice 0. I prefissi `dea5` indicano build/test unitari, non collaudi grafici. Gli hash sotto identificano gli archivi ZIP delle esecuzioni.

## Risultati positivi già verificati in guest

| Ambito | Commit sperimentale | Esecuzione / artifact | SHA-256 archivio o dettaglio |
|---|---|---|---|
| Ubuntu, avvio nativo e fallback | a8b520a88b53566a30a3494af916746b95113b1d | [51456447803](https://github.com/MVisobello/Melania-Desktop/actions/runs/51456447803) / 17714083806 | b39141d8604311af6caff3fc0072d4c5f369a9ab08afbea6bb1e6b465ca2ee1d |
| Mint 22.3 Xfce stock LightDM, PAM, XWayland e fallback | fixture 9ec0b4403f137895dbbfb72515ab8dd2048ca05d; native 0f2474312def12c1adc1118971fa763240d75468 | [51471165465](https://github.com/MVisobello/Melania-Desktop/actions/runs/51471165465) / 17726937221 | f06f07c62853df28ed30ba5cca17ddb2f7579003c8be6631f6dd5a07d8d0981e |
| S3 reale in Debian VM, accesso protetto, ripresa app/input, portal e Labwc | 2f772f4f8926556add29a4f6c1b493c20a522861 | [51451511547](https://github.com/MVisobello/Melania-Desktop/actions/runs/51451511547) / 17712473514 | 731096cedb6889106b26939fbabe5e10efbada51cff4fa02b5e636c27cd6318e |
| Doppio monitor DPI misto, 100/150%, 12 frame | 9308905483ac565aa4c2d67575a0dafa45730411 | [51503087614](https://github.com/MVisobello/Melania-Desktop/actions/runs/51503087614) / 17735532050 | 55c6a8a5d501d94ca9eb58b928cd64d2864d794f31839796b21a8fd5f61d5cd0 |
| Scala secondario GTK, Ripristina | 979cc7b96abf8e5a23a59a989dc5cab9b4cf30ab | [51573578090](https://github.com/MVisobello/Melania-Desktop/actions/runs/51573578090) / 17763389094 | 78f91156712ccfd98d47d40048c1048dc566a4afe097d9de029b7521b336a0fc; 4,276 s |
| Scala secondario GTK, Mantieni | stesso | [51573580664](https://github.com/MVisobello/Melania-Desktop/actions/runs/51573580664) / 17764471628 | 784f102819f862f1dc5cf99d634688fece66085f93161e9aec19c18943877a96; oltre 52 s |
| Scala secondario GTK, scadenza | stesso | [51573582479](https://github.com/MVisobello/Melania-Desktop/actions/runs/51573582479) / 17763247243 | 67bd725f1f504a00f5f989d001e716f6c01663e7275dd9361a515faa428b0e10; 52,542 s |
| Scala primario GTK, Mantieni | b3d2ffa65ee3ac164ebfd9064a455cf034e66739 | [51646327714](https://github.com/MVisobello/Melania-Desktop/actions/runs/51646327714) / 17791729955 | 644484899db286c57e78bdc1af4ecd6910d2e4228ca6575b59b4b7bdc89224d9; oltre 52 s |
| Scala primario GTK, scadenza | stesso | [51650921883](https://github.com/MVisobello/Melania-Desktop/actions/runs/51650921883) / 17795526469 | 2d97a593bcb78572ace56a4b6c6c17e6b73ab42b02e8a1fb582c1c9d9d3af4d9; 52,131 s |
| Scala primario GTK, Ripristina | stesso | [51655304456](https://github.com/MVisobello/Melania-Desktop/actions/runs/51655304456) / 17797716415 | ed65659fd731d4557218ed81a40e4fdba9b18d2ef9205b7b5122405576fb6997; 11,275 s |
| Rotazione secondario 90°, protocollo Ripristina | 7821c792fff400acc5c21442712e02f6a8feff3a | [51660172616](https://github.com/MVisobello/Melania-Desktop/actions/runs/51660172616) / 17799058983 | dc5971e45bdee4b00f05d1d74744eb4c0b8c77feb8ea76f8ce5cdd3e4aba3771 |
| Rotazione secondario 90°, GTK Ripristina | af0844a56bdf1d97fff7d70ce5a63d87efb4458a | [51668723614](https://github.com/MVisobello/Melania-Desktop/actions/runs/51668723614) / 17803240158 | 3a1c8a628e7e7a174d6fb370a5947f9da89dfb47052b304f038a628ba83e1467 |
| Rotazione secondario 90°, Mantieni | b83283b5df8b001801825d4248104c943f723c4d | [51671049489](https://github.com/MVisobello/Melania-Desktop/actions/runs/51671049489) / 17804151459 | 6b0adb075e3e7604ac2a6c418017b0b68640b87051741b2355f7812b859e82f5 |
| Rotazione secondario 90°, scadenza | stesso | [51673194771](https://github.com/MVisobello/Melania-Desktop/actions/runs/51673194771) / 17804099868 | a775d9a33f9f7bfa8abd8736d42a959afcd49dd30acb4c760612a45692fa8066 |
| Frequenza secondario: 74,993 → 60,004 → 74,993 Hz, Ripristina | 1fca8d55d6a1e004015a195323e0f437e0a2e1ca | [51677290728](https://github.com/MVisobello/Melania-Desktop/actions/runs/51677290728) / 17806516053 | a8e9cd16d40f52a3a918519449a7e351af5b40bf357b51714e2bb15bf855611f; 3,668 s |
| Frequenza secondario Mantieni | stesso | [51680582343](https://github.com/MVisobello/Melania-Desktop/actions/runs/51680582343) / 17807527205 | 7f7ad31242fc81f75a67871d347dd1c1db8edceba18f821cbc3c33a277031b55 |
| Frequenza secondario scadenza | stesso | [51683057935](https://github.com/MVisobello/Melania-Desktop/actions/runs/51683057935) / 17807054462 | 50,654 s |
| Risoluzione secondario 1024×768 → 800×600 → 1024×768, Ripristina | 28463f74aa18b37daee0a4855ac2c09062d55f7a | [51685049426](https://github.com/MVisobello/Melania-Desktop/actions/runs/51685049426) / 17807789383 | 66b01967dd4c7cbbd9fdeeae0a6ce1766673e4d1fc93d0e339ea086f4795574b; 2,056 s |
| Risoluzione secondario Mantieni | 1d6f8c00611ac46399d21eb16da2b08d9e9815af | [51686819358](https://github.com/MVisobello/Melania-Desktop/actions/runs/51686819358) / 17810505658 | 10bcb24f04cb008fe8ab713c534ed20da178e048a5ca8bee3f83a6ab59c0a056 |
| Risoluzione secondario scadenza | stesso | [51689307132](https://github.com/MVisobello/Melania-Desktop/actions/runs/51689307132) / 17811062925 | 7ead48fd1b836cc06f1061796e976c131cca1ee3c13a7c6f9dffd9b2f09aa0ec; 54,350 s compreso il ridisegno |
| Risoluzione secondario GTK Ripristina | 1d12f76610c2387c07bbc63be64665b6304fcbd7 | [51691449605](https://github.com/MVisobello/Melania-Desktop/actions/runs/51691449605) / 17811776366 | 8a6d6e084063aff74a0665075e5abaa01f1e123e6067446e08ba7b248d9305d7 |
| Risoluzione primario, pannello/desktop ridimensionati e ripristinati | 1979a426e5e82eeded7594a42303626cbe4093f1 | [51693302296](https://github.com/MVisobello/Melania-Desktop/actions/runs/51693302296) / 17813260751 | 20d41565c49750504081f4dae939b9bbf93ae9a2a9a65488dca519a16af98b23 |
| XWayland durante scala 100→125→100%, xterm originale + 2 app Wayland | d2f68997878c70523746aa775368a723b6dcec81 | [51706693075](https://github.com/MVisobello/Melania-Desktop/actions/runs/51706693075) / 17818466678 | 50245ce9499ab0ec459c0bb1be78277820cce047e4704db2528947b743c1ba2a |
| Scollegamento secondario a sessione stabile | 1d05bb2cbe813023479fe73174fb76760021debf | [51713676498](https://github.com/MVisobello/Melania-Desktop/actions/runs/51713676498) / 17820118670 | c16c03691ea4fc08c8187775cb2838b7b00732fb904b866351f7265130d66a34 |
| Scollegamento durante vero ridisegno GTK della barra | 40e8f5be8ba9b37d1a20dc5992fffba41bcd6904 | [51715767031](https://github.com/MVisobello/Melania-Desktop/actions/runs/51715767031) / 17822240377 | 527c57f5f204cd7d47450668598aab3c87b89cdca4f1146f6915fe3b643d6327 |
| Scollegamento durante aggiornamento SHM dell'app, callback solo dopo nuova pubblicazione, 12 frame | 3cf2eaa016ede7577bde5bf23773edabb7c1eb36 | [51721165417](https://github.com/MVisobello/Melania-Desktop/actions/runs/51721165417) / 17823736949 | 5c6eda86e7b1c4032f1505425c07aca542234b762fce5949b62f061668af9a15 |
| Scollegamento/ricollegamento secondario, 12 frame originali, catalogo rinnovato e ritorno Labwc | dbd237a8455683b11f8985a5eecffe75eadd5bcb | [51722863218](https://github.com/MVisobello/Melania-Desktop/actions/runs/51722863218) / 17824377112 | 34411ce40076ab6ce8fed076bd2d65d0a1ef535748d19ad59ffbd3cbaf232262 |

| Scollegamento secondario selezionato durante anteprima scala 125%, vecchia anteprima ritirata, 12 frame originali | 1264cfd3d4eda8276119399a1f20489e413dc279 | [51724708393](https://github.com/MVisobello/Melania-Desktop/actions/runs/51724708393) / 17825104376 | dbfa5fa301986ee13f9f2a56ec15ea232711f4293522ddaa658cf45f9a8a62df |

Il primo tentativo di ricollegamento aveva verificato la riattivazione effettiva di entrambi i CRTC, ma aveva rifiutato il client perché presumeva che il numero di un global Wayland non potesse essere riutilizzato dopo `global_remove`. La ripetizione ha confermato il riutilizzo legittimo del numero 11 e **un nuovo oggetto effettivo** (proxy 22 al posto di 8; proxy del monitor superstite 7 conservato), ruoli originali 11/16, callback 9–12, catalogo revisione 5 con scelta obsoleta respinta, ripristino console e nuovo Labwc autenticato. Il protocollo distingue la risorsa effettiva dal numero disponibile nel registry.

## Collaudi da concludere

- Ripetere scollegamento/ricollegamento sul pacchetto unico con tutte le integrazioni, anche dopo una modifica confermata.
- Scollegamento del monitor selezionato durante anteprima di rotazione e risoluzione (scala già verificata separatamente), scollegamento primario, collisioni con geometria non invariata, recupero da errori GPU effettivi.
- Bloccare con PAM durante anteprima, riprendere la stessa sessione dopo S3 con impostazioni schermo nuovamente disponibili e decisioni vecchie rifiutate. I prototipi isolati non costituiscono ancora collaudo di queste combinazioni. XWayland, protezione, hotplug e scala frazionaria devono poi essere esercitati in una singola build.
- Collaudo fisico unico: avvio opt-in su hardware con DRM reale, modalità indipendenti, HiDPI, input/cursore/finestre, X11 clipboard e resize, sleep reale, errori GPU, hotplug, CPU/GPU/RAM e pacing con confronto Labwc a parità di carico. Il protocollo di misura è predisposto separatamente; non si attribuiscono prestazioni fisiche alla VM.

## Vincoli di sicurezza e rilascio

Conferma display: 50 secondi. Nessun callback/buffer da una vecchia generazione può essere riutilizzato come prova dopo un cambio del percorso KMS; il prompt d'accesso deve precedere ogni esposizione dei pixel dopo un risveglio protetto. Se perde l'autorità DRM o input, la sessione sperimentale deve ripristinare il percorso sicuro senza aprire input. Nessuna modifica alla sessione predefinita né integrazione in main prima della verifica appropriata.
