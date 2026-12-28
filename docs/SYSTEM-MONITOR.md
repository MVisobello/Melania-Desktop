# Monitor di sistema

Aprire **Impostazioni → Monitor di sistema**. È una pagina locale di sola
lettura, disponibile anche con `melania-settings monitor`. Il campionamento
parte quando si apre la pagina, si interrompe quando la si abbandona, e può
essere messo in pausa e ripreso. Non esegue comandi, non termina processi e
non raccoglie argomenti o variabili d'ambiente dei processi.

- CPU: differenza dei contatori di Linux tra due campioni successivi; il
  100% rappresenta tutte le CPU logiche nel loro insieme.
- RAM: memoria totale meno quella disponibile; swap: uso e totale.
- Processi: PID, nome, percentuale CPU misurata e memoria residente RSS,
  ordinabili per CPU o RAM. RSS non è memoria privata esclusiva: può
  includere pagine condivise. Il monitor mostra i primi 24 processi
  leggibili; i PID riutilizzati non ereditano i contatori precedenti.
- Dischi: letture e scritture per dispositivo a partire da `/proc/diskstats`.
  La rete usa i contatori delle interfacce di `/proc/net/dev`.
- GPU: utilizzo e VRAM solo per i dispositivi DRM che espongono i rispettivi
  contatori; non sono attribuiti valori presunti a driver non supportati.
- Batterie: carica e stato se il sottosistema Linux li rende disponibili.

Le percentuali e le velocità richiedono due campioni; dove mancano dati o
una misura è inaffidabile, appare un trattino o l'indicazione di
indisponibilità. La pagina usa un solo thread per campionare, con un
intervallo di circa due secondi, e un canale di un solo risultato.
La scansione dei processi si ferma dopo 4.096 voci o un tempo di lavoro
limitato; i file del kernel e il numero di dispositivi sono limitati.
I dati rimangono in memoria e non vengono salvati o trasmessi.
