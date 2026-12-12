## Marine Aquarium Screensaver

Acquario marino animato e screensaver nativo per **Linux** scritto in **Rust**, completo di interfaccia grafica di configurazione (`scegli_sfondo`)[cite: 2].

### Caratteristiche principali
- **Supporto X11 e Wayland**: rilevamento nativo dell'inattività su Wayland tramite protocollo `ext-idle-notify-v1` (`--wait-idle`) e su X11 / ambienti compatibili D-Bus (`xprintidle`, Mutter, `org.freedesktop.ScreenSaver`)[cite: 2].
- **Protezione anti-duplicazione**:
  - Avvio a singola istanza per la finestra di configurazione e per il demone in background tramite lock esclusivo (`flock`)[cite: 2].
  - Controllo dello stato di attività per evitare avvii multipli consecutivi dello screensaver durante lo stesso periodo di inattività[cite: 2].
- **Personalizzazione completa**:
  - 5 fondali marini selezionabili con anteprima in tempo reale[cite: 2].
  - Configurazione del numero di pesci (6 specie, fino a 18 pesci totali), presenza del polpo, quantità e velocità delle bollicine[cite: 2].
  - Timer di attivazione configurabile (1–15 minuti), pulsante **Prova Saver** e disattivazione automatica degli altri screensaver di sistema[cite: 2].
  - Interfaccia bilingue **Italiano / Inglese**[cite: 2].
