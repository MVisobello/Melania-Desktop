# Ripristino delle schede di Melania Files

In **Altre operazioni e strumenti** è disponibile l'opzione **Ripristina schede all’avvio**. È disattivata per impostazione iniziale. Il ripristino ricorda fino a otto cartelle locali dell'ultima finestra chiusa normalmente, mantenendone l'ordine e la scheda attiva quando possibile.

Non vengono riaperti collegamenti simbolici, archivi, viste virtuali, URI remoti o volumi non verificabili; le cartelle scomparse e i mount cambiati sono ignorati. L'apertura esplicita di una cartella, URI o nuova finestra non richiama una vecchia sessione. Le schede vengono ripristinate soltanto una volta, al primo avvio normale del processo.

**Dimentica ultima sessione** cancella le schede memorizzate senza toccare file, preferiti, cronologia delle visite o preferenze di visualizzazione. La prossima apertura normale parte dalla cartella personale. Disattivare l'opzione cancella inoltre ogni dato di ripristino e impedisce nuovi salvataggi.

I soli percorsi delle cartelle vengono conservati nello stato locale XDG, in una directory privata e un file a permessi 0600. Nessuna scansione di contenuti o collegamento di rete è necessario. Il salvataggio avviene al termine della finestra; il collaudo usa un processo GTK reale e verifica una chiusura normale con successivo riavvio.
