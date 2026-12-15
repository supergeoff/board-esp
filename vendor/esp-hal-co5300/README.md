# esp-hal-co5300 — adaptation Waveshare 1.75C

Sources `src/` et licences MIT/Apache-2.0 copiées depuis la crate crates.io
`esp-hal-co5300` 0.1.0 (`~/.cargo/registry/src/*/esp-hal-co5300-0.1.0`, révision
amont `4649486c27bde91cc5207b6244352f0d6956eb25` de
[github.com/tssujt/esp-hal-co5300](https://github.com/tssujt/esp-hal-co5300)).
Les exemples et le lockfile amont ne sont pas inclus. La contrainte `esp-hal`
passe de `~1.2` à `~1.3.0` ; le firmware conserve la version verrouillée 1.3.0.

`Driver<T: Interface>` et sa configuration restent utilisables avec un transport
personnalisé, mais `Driver::init()` est spécialisé pour la 1.75C : préambule
Espressif `36:00, 3A:55` avec `Config::default()`, puis `lcd_init_cmds` du BSP
`waveshare__esp32_s3_touch_amoled_1_75c` de `ref/examples/esp-idf/02_lvgl_demo_v9`.
La fenêtre initiale est calculée (466×466, colonne +6, ligne +0) et le profil
est RGB sans miroir, `Rotation::Deg0`, luminosité `0xFF`. Reset bas 10 ms puis
haut 150 ms ; attendre 600 ms après RASET, puis 600 ms après SLPOUT avant DISPON.
Le `29` supplémentaire de `bsp_display_new` est hors de cette table ; si l'on
reproduit cet appel du BSP, utiliser `display_on()` après `init()`.

## Intégration

- SPI2, demi-duplex, mode 0, 40 MHz, MSB d'abord : SCK GPIO38, CS GPIO12,
  SIO0–3 GPIO4/5/6/7. Reset `Output::new(peripherals.GPIO1, Level::High,
  OutputConfig::default())`. Pas de D/C ni de GPIO de rétroéclairage.
- `Co5300::new(spi, [tx0, tx1], rx, reset, Config::default())?` prend un
  `SpiDma<Blocking>`, deux `DmaTxBuf` de même capacité en RAM interne (p. ex.
  4096 octets chacun), un `DmaRxBuf` et le reset. Appeler `init()?` avant
  `clear(0xF800)?` ou avant tout dessin ; `wait()` attend le dernier transfert.
- Avec `embedded-graphics`, `BufferedDisplay::new(&mut display, framebuffer)?`
  emprunte exactement 217 156 `u16` (434 312 octets, p. ex. en PSRAM), les
  efface, puis `flush()?` transmet les régions dessinées alignées sur des
  limites paires. Le dessin utilise les coordonnées logiques sans ajouter +6.
- `write_area` attend des octets RGB565 déjà MSB d'abord ; `write_pixels`,
  `clear` et `BufferedDisplay::flush` convertissent les `u16` (rouge
  `0xF800` → `F8 00`). Ne pas permuter une seconde fois. Le transport QSPI DMA
  reste inchangé ; la reprise `RAMWRC` entre fragments et la lecture `read_id()`
  restent à vérifier sur dalle.

## Test hôte

Depuis la racine du firmware (Git Bash sous Windows), sans carte ni HAL :

```sh
mkdir -p target/host-tests
rustc +stable --edition=2024 --test vendor/esp-hal-co5300/host-tests/waveshare_1_75c.rs -o target/host-tests/waveshare_1_75c.exe
./target/host-tests/waveshare_1_75c.exe
```

Le faux transport enregistre les commandes réellement émises par `Driver` et
leurs données, les changements du reset, les délais et les pixels en mode quad.
