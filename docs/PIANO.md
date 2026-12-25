# AtlasCraft: piano di progetto

Versione 2, 16 dicembre 2026. Licenza: Apache-2.0.
AtlasCraft è un editor desktop di mappe 3D per giochi, in cui l'utente e un agent AI lavorano sulla stessa mappa. Si disegna un'isola a pennellate, si aggiungono strade, acqua, foreste e oggetti, la si visita in Player View, camminando o volando, e la si esporta in Unity o Unreal Engine.

## 1. Principi

1. **Leggerezza.** Solo Rust, UI egui, rendering wgpu. Niente Electron, webview o Node.
2. **Una sola strada per modificare la mappa.** Ogni azione è un comando del motore. Interfaccia, MCP, CLI e chat usano gli stessi comandi: l'agent può fare tutto ciò che fa l'utente, con undo/redo.
3. **Non distruttivo.** Strade, fondazioni e fiumi modificano il terreno sopra quello disegnato a mano. Se si cancellano, il terreno torna com'era.
4. **Niente finti successi.** Se un'operazione non si può fare (per esempio una pendenza impossibile), il programma lo dice.
5. **Regole Craft.** Si seguono gli standard comuni di storytold (`craft-contrib/standards`).

## 2. Cosa si usa di ArtCraft

| Repo | Uso | Licenza |
|---|---|---|
| `storytold/craft-libs` | Base del programma: librerie condivise | MIT o Apache-2.0 |
| `storytold/craft-contrib` | Regole di sviluppo | (solo lettura) |
| `storytold/artcraft` | Facoltativo, più avanti: generazione 3D a pagamento | MIT o Apache-2.0 |
| `storytold/artcraft-services` | Non serve: è backend e siti web | Licenza propria, restrittiva |

La licenza di `artcraft-services` vieta di vendere il codice o usarlo per prodotti concorrenti: **non se ne copia nulla**.

### Librerie da craft-libs (un solo `rev` fissato)

| Funzione | Crate |
|---|---|
| Interfaccia, temi | `craft-ui`, `craft-theme` |
| Traduzioni (inglese come chiave; italiano; altre lingue) | `craft-i18n` |
| MCP e collegamento alla finestra aperta | `craft-mcp-server`, `craft-control`, `craft-automation` |
| Impostazioni, scorciatoie, salvataggio sicuro | `craft-settings`, `craft-keymap`, `craft-atomic` |
| Modelli 3D | `craft-mesh` (legge e scrive GLB), `craft-mesh-ops` |
| Avvio GPU, servizi di sistema, contenitore del progetto | `craft-gpu`, `craft-platform`, `craft-zip` |

Requisiti: Rust 1.95 o successivo, edizione 2024, la versione di egui/eframe (0.37) e di winit indicata da craft-libs.

### Regole Craft che incidono sul progetto

- La visita in prima persona si chiama **Player View** (Cammina / Vola).
- Il server MCP parte solo con `--automation-read-root` e `--automation-write-root` e non accede a file fuori.
- Testi sempre tramite traduzioni, comandi da tastiera e accessibilità, colori dai token del tema.
- Ogni asset è originale o con licenza ammessa, con provenienza registrata. Niente codice GPL (Blender si usa solo come programma esterno).
- Deroga prevista: gli script di importazione per Unity (C#) e Unreal (Python) non sono in Rust.

## 3. Architettura

```
crates/
  core      mappa, comandi, undo/redo, salvataggio (senza grafica)
  terrain   heightmap a chunk, pennelli, modificatori
  roads     grafo stradale, profili, rotonde, geometria
  render    viewport 3D su wgpu
  player    camera, Player View: camminata, volo, collisioni
  export    Unity, Unreal, glTF
  agent     chat: collegamento alle CLI
  app       interfaccia egui
  cli       atlascraft-cli (comandi e server MCP)
```

`core`, `terrain`, `roads` ed `export` non dipendono dalla grafica: si testano e si usano anche senza finestra.

## 4. Mappa e terreno

- Unità: metri, asse Y verso l'alto. Personaggio alto 1,8 m.
- Cella di 1 m (scelta alla creazione: 0,5 / 1 / 2 m). Chunk di 128 × 128 celle.
- **Senza limite fisso:** esistono solo i chunk toccati. Il limite reale è la RAM; a 1 m, 4 × 4 km sono circa 135 MB di soli dati terreno.
- Si parte da una griglia trasparente. Alzando o scavando, la griglia diventa terreno; con lo strumento acqua diventa acqua. Ciò che resta vuoto diventa mare: la mappa è un'isola, con la costa raccordata in automatico.
- Materiali (erba, roccia, sabbia, terra...) assegnati per pendenza e quota, correggibili a mano.
- "Buchi" nel terreno per incastonare strutture.
- Nella prima versione c'è una quota per punto: i ponti funzionano, grotte e gallerie arrivano dopo (fase 11).
- **Grotte e gallerie, da prevedere da subito:** il terreno resta una heightmap; gli spazi sotterranei saranno volumi scavati con una propria geometria, collegati alla superficie tramite i buchi. Il formato del progetto, le collisioni di Player View e l'esportazione non devono dare per scontata una sola quota per punto.

## 5. Interfaccia

```
+---------------------------------------------------------------------+
| Menu · opzioni del pennello (dimensione, durezza, forma, intensità) |
+----+------------------------------------------+---------------------+
| S  |                                          | [Chat] [Asset]      |
| t  |              Viewport 3D                 |                     |
| r  |                                          | provider, modello   |
| .  |                                          | messaggi, azioni    |
+----+------------------------------------------+---------------------+
| Coordinate · quota · FPS · memoria · stato agent                    |
+---------------------------------------------------------------------+
```

### Comandi di vista

| Azione | Comando |
|---|---|
| Muoversi | WASD |
| Zoom | Rotella |
| Ruotare attorno al punto sotto il puntatore | Rotella premuta, o Shift + trascinamento |
| Entrare/uscire da Player View | Pulsante o Tab (rimappabile) |
| Ruotare un oggetto di 90° | R |
| Rotazione libera sull'asse Y | Shift+R, poi rotella (la rotella non fa zoom) |

### Strumenti (barra sinistra)

| Strumento | Comportamento |
|---|---|
| Alza / Abbassa | Modifica la quota |
| Smussa | Ammorbidisce |
| Spiana (aggiunto) | Porta alla quota del punto di partenza |
| Fiume | Si traccia una linea: scava l'alveo, larghezza e profondità regolabili, l'acqua non va mai in salita |
| Lago | Riempie un bacino fino al livello scelto |
| Foresta | Semina alberi da una lista di specie: densità, distanza minima, variazione; evita strade ed edifici |
| Strada / Sentiero | Vedi sezione 6 |
| Gomma (aggiunto) | Rimuove oggetti, acqua o vegetazione |
| Pennello programmabile | Lo configura l'agent; sparge a caso gli asset scelti (vedi sotto) |
| Fondo (aggiunto) | Dipinge di cosa è fatto il terreno o la strada (asfalto, asfalto rotto, erba, ghiaia, fango, scivoloso), senza cambiare la quota |
| Punto di partenza, Confini, Zona (aggiunti) | Segnano ciò che un gioco legge dalla mappa: dove si comincia e in che direzione, fin dove si può andare, le aree con un nome |

### Pennello programmabile

L'agent crea il pennello via MCP e l'utente lo usa per dipingere. Può spargere qualsiasi asset: case a caso, rocce, auto, ombrelloni.

- Elenco di asset con un peso per ciascuno.
- Densità, distanza minima, rotazione e scala casuali.
- Allineamento: verticale, secondo la pendenza o rivolto verso la strada.
- Esclusioni: strade, acqua, altri oggetti, pendenze eccessive.
- Comportamento sul terreno ereditato da ogni asset (per esempio le fondazioni delle case).
- Seme casuale salvato: il risultato è ripetibile e una pennellata si annulla in un passo.

I pennelli si salvano nel progetto con un nome. Sono regole dichiarative, non codice eseguito dal programma. La Foresta usa lo stesso motore.

## 6. Strade

### Modello

La rete è un grafo: **nodi** e **tratti**. Il tratto da un incrocio all'altro è un oggetto unico e modificabile.

- Tratto: tipo (strada o sentiero), corsie per senso (0–3, almeno una in totale; 0 in un senso = senso unico), livello.
- Nodo: posizione, quota (automatica o fissata), flag curva morbida o angolo a 90°, marciapiede.
- Proporzioni di partenza: corsia 3,25 m; sentiero da 0,9 m a 3,25 m; marciapiede 1,5 m.

### Disegno e modifica

- Il pennello non ha dimensione: traccia una sola linea.
- **Streamline:** stabilizza il tratto mentre si disegna e poi lo approssima con pochi archi ampi. L'intensità è regolabile.
- Cliccando una strada appare la linea centrale; premendo in un punto si aggiunge un nodo da trascinare per creare curve e angoli.
- Due strade alla stessa quota che si toccano creano un incrocio. A livelli diversi si scavalcano.
- Marciapiede attivabile per nodo, lato sinistro e destro separati, con larghezza propria o predefinita globale. Tra due nodi la larghezza si raccorda.

### Quota e pendenza

1. La strada segue il terreno sottostante, come dipinta.
2. Il profilo viene poi lisciato alzando o abbassando i punti, in base a quelli vicini, per evitare sobbalzi alle auto.
3. Con il flag **pendenza massima** il programma scava o riporta terra per rispettarla (tornanti di montagna). Scarpate raccordate in automatico.
4. Se tra due quote fissate il limite è impossibile, il tratto viene segnalato con la pendenza reale.
5. I sentieri scavano e spianano soltanto, senza riporti.

### Rotonde

- Si seleziona lo strumento, si clicca il centro di un incrocio e si trascina il raggio.
- Le strade collegate si sdoppiano in entrata e uscita, che divergono leggermente formando l'isola spartitraffico triangolare. Apertura e lunghezza sono regolabili.
- La rotonda è a senso unico; il senso dipende dall'impostazione guida a destra (predefinita) o a sinistra.
- Raggio minimo calcolato dal numero di corsie.

### Livelli e ponti

Ogni tratto può stare a un livello diverso: cavalcavia, autostrade sopraelevate, ponti su acqua. Impalcato, pilastri e rampe sono generati dal programma.

## 7. Asset

### Formato

Ogni asset è una cartella con `model.glb` (glTF 2.0, metri, Y in alto, origine al centro della base) e `asset.json`:

- nome, categoria, miniatura, provenienza e licenza;
- impronta a terra e direzione del fronte (per allineare le porte alla strada);
- comportamento sul terreno: **adatta** (spiana, scava o riporta), **fondazione**, **incastona**;
- asset di fondazione predefinito;
- collisioni e livelli di dettaglio.

### Posizionamento

Si trascina dalla scheda Asset; si vede l'oggetto in trasparenza e, col flag in alto attivo, l'anteprima della modifica al terreno. Il rilascio conferma, Esc annulla.

### Fondazioni

Sono asset separati (mattoni, pietra, cemento) che si adattano al perimetro e riempiono il dislivello sotto l'edificio. Ne forniamo alcune; l'AI può crearne altre.

### Libreria iniziale

Poche decine di oggetti originali generati con script Blender: case, palazzi, alberi, panchine, idranti, ombrelloni, auto, segnaletica, staccionate, lampioni, fondazioni.

### Creazione da parte dell'agent

1. L'agent chiede via MCP la guida asset (scala, origine, limite di triangoli, nomi).
2. Crea il modello con uno script Blender o altro strumento a sua disposizione.
3. Lo importa; il programma controlla dimensioni, origine, triangoli e materiali e restituisce gli errori da correggere.

AtlasCraft non esegue script: li esegue l'agent, con i permessi della sua CLI.

## 8. Agent: MCP e chat

### Due modi di lavorare, stessi comandi

- **Client esterno:** si usa la propria CLI o app abituale collegata a `atlascraft-cli mcp`, con la chat disattivata. Se il programma è aperto le modifiche si vedono in tempo reale; altrimenti si lavora senza finestra.
- **Chat integrata:** la chat avvia la CLI già installata e le collega lo stesso MCP.

Il server ascolta solo in locale, con un token per ogni avvio.

### Strumenti MCP

| Gruppo | Esempi |
|---|---|
| Lettura | riepilogo mappa, quote di un'area, elenco strade e oggetti, selezione dell'utente |
| Vista | immagine dall'alto o da una camera scelta |
| Terreno e acqua | pennellate, spianamento, fiumi, laghi |
| Strade | crea, modifica nodi, rotonda, controlla pendenze |
| Fondi e luoghi | dipinge i fondi; partenza, confini e zone |
| Oggetti | cerca, importa, posiziona, sposta, semina |
| Lotto | molti comandi in un solo passo di undo |

Per automazioni più complesse l'agent scrive script che chiamano `atlascraft-cli`.

### Collaborazione

1. L'utente disegna una bozza.
2. Chiede all'agent di migliorarla; l'agent legge lo stato e guarda le immagini.
3. Le sue modifiche formano un gruppo evidenziato, che l'utente **accetta o annulla** in blocco.

### Collegamento agli abbonamenti

| Piattaforma | Come si collega la chat |
|---|---|
| Claude Code | processo `claude` in modalità stream JSON |
| Codex | `codex app-server` |
| opencode | `opencode acp` |

**Ognuno collega il proprio account.** Nel pannello chat il pulsante "Collega" avvia l'accesso della CLI ufficiale (nel suo terminale e nel browser). L'accesso resta dentro la CLI: AtlasCraft non chiede, legge né salva credenziali, e non usa mai l'account di chi lo sviluppa. Il pannello mostra provider, modello, messaggi, azioni in corso, richieste di permesso e pulsante di stop. I tre adattatori sono in Rust e vanno provati nella fase 0.

**Condizioni da rispettare.** La [documentazione legale di Claude Code](https://code.claude.com/docs/en/legal-and-compliance) permette all'utente di usare il proprio abbonamento nel programma ufficiale non modificato e vieta a terzi di gestirne le credenziali. Dice anche che un prodotto che esegue Claude Code richiede l'accettazione dei Commercial Terms, anche se ogni utente usa il proprio account, e che i terzi non possono offrire il login Claude.ai dentro la loro applicazione. Prima di **distribuire** AtlasCraft va chiesto ad Anthropic se avviare il login della CLI dal pannello è consentito. Le condizioni di OpenAI per Codex vanno verificate allo stesso modo. Se la chat integrata non fosse consentita, resta il client esterno via MCP.

## 9. Formato del progetto `.atlas`

Archivio ZIP compresso:

```
project.json      versione, unità, impostazioni
chunks/X_Z.bin    quote (precisione 1 cm), materiali, maschere
roads.json        nodi e tratti
water.json        fiumi e laghi
surfaces/X_Z.bin  fondi dipinti, un byte per campione
places.json       partenza, confini e zone
objects.json      istanze, foreste e semine (regole + seme, non ogni albero)
brushes.json      pennelli programmabili
assets/           solo gli asset usati
```

Scrittura atomica, salvataggio automatico, numero di versione per le migrazioni. Geometrie di strade e foreste si rigenerano all'apertura.

## 10. Esportazione

| | Unity | Unreal Engine |
|---|---|---|
| Terreno | RAW 16 bit a riquadri di lato 2ⁿ+1 | PNG/R16 ricampionato a una dimensione Landscape valida |
| Materiali | splatmap | weightmap |
| Strade, ponti, fondazioni, acqua | GLB | GLB |
| Oggetti e alberi | posizioni in JSON + GLB | posizioni in JSON + GLB |
| Dati per il gioco (mezzeria e larghezza delle strade, fondi, partenza, confini, zone) | nel manifest | nel manifest; lo script crea il Player Start e i muri invisibili dei confini |
| Importazione | script editor C# | script editor Python |

Unity richiede un importatore glTF (per esempio il pacchetto glTFast). Dimensioni e passaggi esatti vanno confermati importando nei due motori: è una prova della fase 0.

## 11. Leggerezza: obiettivi da misurare

Riferimento: grafica integrata Intel UHD 750.

- 60 FPS su 1 km² con circa 20.000 istanze.
- Nessun ridisegno e CPU quasi ferma quando non si interagisce.
- Avvio in meno di 2 secondi con un progetto vuoto.

Tecniche: chunk con livelli di dettaglio, frustum culling, instancing, coordinate relative alla camera, lavoro pesante fuori dal thread grafico.

## 12. Roadmap

Ogni fase finisce con qualcosa di provabile.

| Fase | Contenuto | Finita quando |
|---|---|---|
| 0. Fondamenta e rischi | workspace, craft-libs, finestra vuota IT/EN; prove di viewport wgpu, delle tre CLI, di importazione in Unity e Unreal | le prove hanno un esito scritto |
| 1. Terreno | chunk, pennelli, camera, undo, salvataggio | si disegna un'isola e si riapre |
| 2. Player View | camminata e volo con collisioni | si percorre l'isola |
| 3. MCP | comandi terreno e immagini via agent, client esterno | un agent modifica la mappa aperta |
| 4. Asset | libreria, trascinamento, rotazione, adattamento, fondazioni, importazione da agent | si posa una casa in pendenza |
| 5. Esportazione base | terreno e oggetti | la mappa si apre nei due motori |
| 6. Acqua, foreste, pennello programmabile | fiumi, laghi, semina | l'agent crea un pennello e l'utente ci dipinge |
| 7. Strade | disegno, streamline, incroci, corsie, marciapiedi, profilo | |
| 8. Strade avanzate | rotonde, livelli, ponti, pendenza massima | una strada di montagna con tornanti |
| 9. Chat integrata | tre provider, accetta/annulla | si collabora senza uscire dal programma |
| 10. Rilascio | esportazione completa, pacchetti Linux, macOS, Windows, documentazione | |
| 11. Grotte e gallerie | volumi sotterranei, gallerie stradali | si attraversa una montagna in Player View e nei due motori |

Per ogni nuovo comando si aggiunge il relativo strumento MCP nella stessa fase. macOS e Windows si compilano in CI dalla fase 0.

## 13. Rischi

| Rischio | Contromisura |
|---|---|
| Geometria di incroci e rotonde complessa | fasi separate, casi di prova dedicati |
| craft-libs cambia spesso | `rev` fissato, aggiornamenti in modifiche a parte |
| Condizioni d'uso degli abbonamenti cambiano | chat isolata in `agent`; il client MCP esterno funziona comunque |
| Importazione nei motori diversa dal previsto | prova in fase 0 |
| Modelli generati dall'AI di qualità irregolare | controlli automatici all'importazione, anteprima |

## 14. Come si comincia (fase 0)

1. Repo vuota su GitHub, collegata a questa cartella; poi licenza Apache-2.0, README e `.gitignore`.
2. Installare Rust con rustup (1.95 o successivo).
3. Scheletro del workspace e finestra con `craft-ui`, in italiano e inglese. Compilazione su Linux, macOS e Windows in CI.
4. Prova del viewport: un chunk di terreno in wgpu dentro la finestra, misurato sulla UHD 750.
5. Prova delle CLI: collegare a ciascuna un server MCP minimo e scambiare un messaggio (Codex va installato).
6. Prova di esportazione: un terreno di esempio importato in Unity e in Unreal.
7. Esiti scritti in `docs/fase0.md` e piano aggiornato di conseguenza.

## 15. Punti aperti

1. Condizioni d'uso di Claude Code e Codex, da chiarire prima di distribuire.
2. Controllare che il nome "AtlasCraft" sia libero prima di pubblicare.
