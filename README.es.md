<p align="right"><a href="README.md">English</a> · <b>Español</b></p>

<p align="center">
  <img src="docs/assets/logo.svg" alt="Logo de Torrente: unas gafas de sol de aviador" width="260">
</p>

<h1 align="center">Torrente</h1>

<p align="center">
  <b>Un cliente BitTorrent de terminal que funciona <i>solo</i> sobre I2P.<br>
  Tu dirección IP nunca llega a un peer ni a un tracker.</b>
</p>

<p align="center">
  <a href="https://github.com/NUXX-G/torrente/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/NUXX-G/torrente/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/NUXX-G/torrente/releases/latest"><img alt="Última versión" src="https://img.shields.io/github/v/release/NUXX-G/torrente?sort=semver&color=e8873a"></a>
  <a href="LICENSE"><img alt="Licencia: MIT" src="https://img.shields.io/badge/licencia-MIT-blue"></a>
  <img alt="Plataformas: Linux, Windows, macOS" src="https://img.shields.io/badge/plataformas-Linux%20%7C%20Windows%20%7C%20macOS-555">
  <img alt="Escrito en Rust" src="https://img.shields.io/badge/rust-1.92%2B-b7410e?logo=rust">
</p>

La mayoría de los clientes BitTorrent muestran tu dirección IP a todos los peers de un
enjambre, y cualquiera puede recopilarla. Torrente envía todo su tráfico BitTorrent a
través de [I2P](https://geti2p.net/), una red anónima. Los peers y los trackers solo ven
una dirección I2P. No hay modo "híbrido", ni vuelta a internet normal, ni ningún ajuste que
provoque fugas. Si la conexión con I2P se cae, Torrente detiene todas las transferencias
hasta que vuelva.

Se instala con un solo comando, se configura con un asistente breve, incluye su propio
router I2P ([i2pd](https://i2pd.website/)) y pone en cuarentena cada descarga terminada
hasta que se ha comprobado si contiene malware.

<p align="center">
  <img src="docs/assets/demo.gif" alt="La interfaz de terminal de Torrente: lista de torrents, pestañas de detalle, añadir un enlace magnet y la pantalla de ayuda" width="900">
</p>

> La animación y las capturas son de la interfaz real de Torrente con datos de ejemplo
> inventados. Se generan desde [`docs/tapes`](docs/tapes) con
> [VHS](https://github.com/charmbracelet/vhs).

---

## Contenido

- [Características](#características)
- [Comparativa](#comparativa)
- [Instalación](#instalación)
- [Inicio rápido](#inicio-rápido)
- [Cómo funciona la privacidad](#cómo-funciona-la-privacidad)
- [Seguridad](#seguridad)
- [Velocidad: qué esperar](#velocidad-qué-esperar)
- [Capturas](#capturas)
- [Preguntas frecuentes](#preguntas-frecuentes)
- [Compilar desde el código fuente](#compilar-desde-el-código-fuente)
- [Contribuir, seguridad y licencia](#contribuir-seguridad-y-licencia)
- [Aviso legal](#aviso-legal)

## Características

- 🕶️ **Solo I2P.** Cada conexión con un peer, cada announce a un tracker y cada mensaje de
  la DHT pasa por el puente SAM del router I2P. Los trackers que no son `.i2p` se ignoran,
  los peers IPv4/IPv6 se rechazan y nunca se hace una consulta DNS de internet.
- 🛑 **Kill switch siempre activo.** Si el router o la sesión SAM se caen, todo el tráfico
  se detiene al instante y solo se reanuda cuando la sesión vuelve. No se puede desactivar.
- 🧳 **Todo incluido.** El router I2P viene con Torrente. También puedes usar tu propio i2pd
  o Java I2P.
- 🧪 **Cuarentena para las descargas.** Los archivos terminados se comprueban antes de
  llegar a tu carpeta: tipo de archivo (ejecutables disfrazados, dobles extensiones,
  contenido que no corresponde al nombre), ClamAV si está instalado y consultas online
  opcionales que envían **solo los hashes**, por Tor. Torrente nunca abre ni ejecuta lo que
  descarga.
- 🧅 **Perfiles de túnel.** *Máximo anonimato* (3 saltos) es el perfil por defecto. Hay
  también *Equilibrado* y *Rápido*, y Torrente te avisa de lo que pierdes con ellos.
- 👤 **Identidad a tu elección.** Por defecto tienes una dirección I2P nueva en cada
  arranque, así que tus sesiones no se pueden relacionar. Puedes elegir una identidad
  persistente para compartir a largo plazo.
- 🔒 **Privacidad local.** Sin logs por defecto. El estado local (lista de torrents,
  identidad, caché de análisis) se puede cifrar con contraseña (Argon2id +
  XChaCha20-Poly1305).
- ⚡ **Pensado para la alta latencia.** Peticiones en cadena y tiempos de espera adaptativos,
  "rarest first" y endgame, una sesión SAM de larga duración, announces UDP y la DHT de
  I2P, para sacar toda la velocidad que permiten los túneles.
- 🧲 **Cliente completo.** Enlaces magnet, archivos `.torrent`, PEX, la DHT de I2P,
  prioridades de archivo, descarga secuencial, cola, límites de ratio y de tiempo
  compartiendo, límites de velocidad globales y por torrent, y creación de torrents.
- 📰 **Automatización.** Feeds RSS `.i2p` con reglas de descarga, búsqueda en fuentes
  `.i2p` y un programador de límites de velocidad y pausas por día y hora.
- 📱 **Control remoto por I2P** (desactivado por defecto). Páginas web sencillas sin
  JavaScript, servidas en su propia dirección I2P y protegidas con contraseña.
- 🖥️ **Interfaz de terminal** en español e inglés, con ratón, teclas de vim y modo ASCII,
  además de subcomandos para scripts (`torrente add`, `list`, `status --json`…).
- 🚫 **Cero telemetría.** Torrente nunca busca actualizaciones por su cuenta. `torrente
  update` solo se ejecuta cuando tú lo pides, va por Tor y verifica una firma antes de
  reemplazar nada.

## Comparativa

Es una comparación general con configuraciones típicas, no un análisis de ningún programa
concreto. Comprueba cómo se comporta tu propio cliente.

| | Cliente BitTorrent típico | Cliente típico con I2P activado | **Torrente** |
|---|---|---|---|
| Tu IP visible para peers y trackers | Sí | Depende de la configuración: los modos "mixtos" también usan internet normal | **Nunca**: solo direcciones I2P |
| Modo solo I2P | — | Normalmente opcional | **Siempre; no se puede desactivar** |
| Kill switch si I2P se cae | — | Normalmente no viene incluido | **Incluido y siempre activo** |
| Consultas DNS de internet | Sí | A menudo (trackers, web seeds, comprobar actualizaciones) | **Nunca** |
| Trackers y peers fuera de `.i2p` | Se usan | A menudo se usan junto a I2P | **Se ignoran y se rechazan** |
| Cuarentena y análisis antimalware | Poco habitual | Poco habitual | **En cada descarga**: tipos de archivo, ClamAV, consultas de hash opcionales por Tor |
| Comprobación de actualizaciones | A menudo automática | A menudo automática | **Solo manual**, por Tor y firmada |
| Velocidad | Rápida | Rápida fuera de I2P, más lenta dentro | Limitada por los túneles de I2P (ver [Velocidad](#velocidad-qué-esperar)) |

La contrapartida: Torrente solo puede descargar de enjambres que tengan peers en I2P. Un
torrent que solo existe en internet normal no se descargará, y es intencionado.

## Instalación

Cada versión está firmada con [minisign](https://jedisct1.github.io/minisign/). Los scripts
de instalación comprueban la firma y el SHA-256 de la descarga **antes** de instalar nada.
No necesitan permisos de administrador y no cambian nada más en tu sistema.

### Linux y macOS

```sh
curl -fsSL https://raw.githubusercontent.com/NUXX-G/torrente/main/install.sh | sh
```

Esto instala `torrente` en `~/.local/bin` y su router I2P en `~/.local/libexec/torrente`.

<details>
<summary>¿Prefieres leer el script antes? (recomendado)</summary>

```sh
curl -fsSLO https://raw.githubusercontent.com/NUXX-G/torrente/main/install.sh
less install.sh
sh install.sh
```
</details>

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/NUXX-G/torrente/main/install.ps1 | iex
```

Esto instala en `%LOCALAPPDATA%\Programs\Torrente` y añade esa carpeta al PATH de tu
usuario.

<details>
<summary>¿Prefieres leer el script antes? (recomendado)</summary>

```powershell
irm https://raw.githubusercontent.com/NUXX-G/torrente/main/install.ps1 -OutFile install.ps1
notepad install.ps1
powershell -ExecutionPolicy Bypass -File install.ps1
```
</details>

### Gestores de paquetes

| Sistema | Comando |
|---|---|
| macOS / Linux (Homebrew) | `brew install NUXX-G/torrente/torrente` |
| Windows (Scoop) | `scoop bucket add torrente https://github.com/NUXX-G/scoop-torrente` y después `scoop install torrente` |
| Windows (winget) | `winget install Torrente.Torrente` (en revisión en winget-pkgs; mientras tanto, usa Scoop o el script de instalación) |
| Debian, Ubuntu | descarga `torrente_<versión>_amd64.deb` (o `arm64`) de [Releases](https://github.com/NUXX-G/torrente/releases) y ejecuta `sudo apt install ./torrente_*.deb` |
| Fedora, openSUSE | descarga el `.rpm` de [Releases](https://github.com/NUXX-G/torrente/releases) y ejecuta `sudo dnf install ./torrente-*.rpm` |
| Arch Linux (AUR) | `torrente-bin`, próximamente (el registro en AUR está pausado); mientras tanto, usa el script de instalación |
| Rust (cargo) | `cargo install --locked --git https://github.com/NUXX-G/torrente torrente` |

> Con `cargo install` solo obtienes el binario `torrente`. También necesitas un router I2P:
> instala i2pd desde los paquetes de tu sistema o activa SAM en Java I2P. El asistente lo
> detecta en el primer arranque.

### Verificar una descarga

Si descargas una versión a mano, compruébala antes de ejecutarla. Necesitas `SHA256SUMS`,
`SHA256SUMS.minisig` y tu archivo, desde la
[página de la versión](https://github.com/NUXX-G/torrente/releases):

```sh
minisign -Vm SHA256SUMS -P RWQlCg0MeTkS8/GRjaS3JzuPogfw3xyeatJJ+Cr8oOG8cqc3M8SflDNu
sha256sum -c SHA256SUMS --ignore-missing     # macOS: shasum -a 256 -c SHA256SUMS --ignore-missing
```

El *comentario de confianza* de la firma indica la versión (`torrente X.Y.Z`). Está cubierto
por la firma, así que nadie puede hacer pasar una versión antigua por una nueva.

### Avisos de Windows y macOS

Los binarios de Torrente están firmados con minisign, pero no con un certificado de
Microsoft ni de Apple, así que el sistema puede avisarte:

- **Windows SmartScreen** ("Windows protegió tu PC"): primero verifica la descarga como se
  explica arriba y después pulsa **Más información → Ejecutar de todas formas**. El script
  de instalación no provoca este aviso, porque no descarga a través del navegador.
- **macOS Gatekeeper** ("no se puede abrir porque no se puede verificar el desarrollador"):
  el script de instalación y Homebrew lo evitan. Si descargaste un archivo con el
  navegador, verifícalo y ejecuta `xattr -d com.apple.quarantine torrente i2pd` en la
  carpeta extraída (o usa *Ajustes del Sistema → Privacidad y seguridad → Abrir igualmente*).
- Algunos antivirus marcan **`i2pd.exe`** como "programa potencialmente no deseado" porque
  es un router de red. Torrente incluye la versión oficial de i2pd, verificada con su
  SHA-512 publicado.

## Inicio rápido

1. Ejecuta **`torrente`**. La primera vez, un asistente breve te pregunta el idioma, explica
   cómo se protege tu privacidad, encuentra o arranca el router I2P y te pide la carpeta de
   descargas y el perfil de túnel.
2. Espera a que aparezca **`I2P: listo`** en la barra de estado. En el primer arranque el
   router necesita unos minutos para integrarse en la red. Los siguientes arranques son
   mucho más rápidos.
3. Pulsa **`a`**, pega un enlace magnet (o la ruta de un archivo `.torrent`, o una dirección
   `.torrent` en `.i2p`) y pulsa **Enter**. Ya está.

Desde la línea de comandos:

```sh
torrente daemon &                        # sin interfaz: router y descargas en segundo plano
torrente add "magnet:?xt=urn:btih:…"     # añadir a la instancia en marcha (interfaz o daemon)
torrente list                            # qué se está descargando
torrente status                          # router, kill switch y velocidades
torrente doctor                          # diagnostica problemas, con una solución para cada uno
```

Teclas principales: `↑/↓` seleccionar · `1`–`5` pestañas de detalle · `p` pausar ·
`d` quitar · `s` secuencial · `F1`–`F6` (o `Alt+1`–`6`) pantallas · `t` perfil de túnel ·
`?` ayuda · `q` salir.

## Cómo funciona la privacidad

```mermaid
flowchart LR
    subgraph PC["Tu equipo"]
        T["Torrente"] -- "puente SAM (solo local)" --> R["Router I2P (i2pd)"]
    end
    R == "túnel de salida: 3 saltos cifrados" ==> N(("Red I2P"))
    N == "túnel de entrada del peer: 3 saltos" ==> P["Peer o tracker<br/>(solo ve una dirección I2P)"]
    T -. "bloqueado: internet directo, DNS, peers IPv4/IPv6" .-x X["Internet"]
```

- Torrente solo habla con el router I2P de tu propio equipo, a través de su interfaz SAM.
  Nunca abre una conexión con un peer, un tracker o un servidor DNS.
- El router envuelve tu tráfico en capas de cifrado y lo envía por **túneles** formados por
  otros routers I2P. Cada uno solo conoce el salto anterior y el siguiente. El peer del otro
  extremo también se oculta tras sus propios túneles.
- Los peers y los trackers ven un **destino** I2P (una dirección criptográfica larga) en
  lugar de tu IP. Por defecto es nuevo en cada arranque, así que tus sesiones no se pueden
  relacionar.
- Si el router o la sesión fallan, el **kill switch** lo detiene todo. No existe ningún
  camino que recurra a una conexión directa.
- Un **test de fugas** automático ([`scripts/leak-test.sh`](scripts/leak-test.sh), que se
  ejecuta en CI) registra cada paquete que envía Torrente mientras descarga, y falla si uno
  solo va a otro sitio que no sea el puerto SAM del router.

Las únicas conexiones fuera de I2P son las consultas antimalware **opcionales** por hash y
`torrente update`, que es **manual**. Las dos están apagadas hasta que las usas, y las dos
van por Tor por defecto.

## Seguridad

**Cuarentena.** Las descargas se escriben en una carpeta de cuarentena. Cuando termina un
torrent, se calcula el hash de cada archivo y se comprueba:

- **Tipo de archivo** (siempre activo, sin red): extensiones peligrosas, dobles extensiones
  como `video.mp4.exe`, contenido que no corresponde al nombre (comprobado por sus bytes
  mágicos), ejecutables dentro de un torrent de "vídeo" o "música", archivos comprimidos
  con contraseña.
- **ClamAV** (activo por defecto si está instalado): local, sin red.
- **Consultas online** (desactivadas por defecto): VirusTotal, MalwareBazaar, Hybrid
  Analysis y MetaDefender, consultados **solo por hash** y por Tor. Los archivos nunca se
  suben, y Torrente no tiene ninguna opción para subirlos.

Los archivos limpios pasan a tu carpeta de descargas. Los que reciben el veredicto
*sospechoso* o *malicioso* se quedan en cuarentena, con una alerta, hasta que los borres,
los mantengas ahí o los liberes con una confirmación explícita. *Desconocido* no significa
*limpio*.

**Actualizaciones firmadas.** `torrente update` descarga por Tor (o desde un mirror `.i2p`).
Comprueba la firma minisign y el SHA-256 antes de reemplazar el binario, y rechaza las
versiones antiguas.

**Motor reforzado.** Todo el código es Rust seguro (`#![forbid(unsafe_code)]` en todos los
crates). Los parsers de red tienen límites de tamaño estrictos y se someten a fuzzing
continuo. Las rutas de los archivos descargados se sanean para que un torrent no pueda
escribir fuera de su carpeta. Los peers que envían datos incorrectos se bloquean.

### Modelo de amenazas (resumen)

**Torrente te protege de:**
- que los peers, los trackers o cualquiera que observe un enjambre conozcan tu IP;
- que tu proveedor de internet vea *qué* descargas o *con quién* intercambias datos (sí
  puede ver que usas I2P);
- las fugas accidentales: trackers de internet normal, consultas DNS, peers IPv4/IPv6 o un
  fallo del router que de otro modo acabaría en una conexión directa;
- ejecutar por accidente malware disfrazado.

**Torrente no te protege de:**
- un equipo comprometido, o del malware que tú decidas liberar de la cuarentena y abrir;
- un adversario capaz de vigilar grandes partes de la red I2P o tu propia conexión durante
  mucho tiempo (los ataques de tiempos y correlación son un límite conocido de las redes
  anónimas de baja latencia);
- revelarte a través de lo que compartes: nombres de archivo, metadatos dentro de los
  archivos o torrents que crees;
- los perfiles de túnel *Rápido* o personalizados, que cambian anonimato por velocidad
  (Torrente te avisa);
- la ley: el anonimato no convierte en legal compartir de forma ilegal.

## Velocidad: qué esperar

I2P añade latencia: cada pieza viaja por varios saltos cifrados en routers de voluntarios.
Espera **desde decenas hasta unos cientos de KiB/s por torrent**, según cuántos peers I2P
tenga el enjambre y lo sanos que estén los túneles. Es mucho más lento que un cliente de
internet normal, y es el precio del anonimato.

Formas de ganar velocidad sin perder privacidad:

- **Deja Torrente funcionando** (`torrente daemon`). Un router que sigue conectado
  construye mejores túneles, y su base de datos de red se conserva entre ejecuciones, así que
  los siguientes arranques son rápidos.
- **Comparte ancho de banda con la red I2P.** El valor por defecto es generoso a propósito:
  los routers que aportan consiguen mejores túneles.
- **Comparte (seed).** Los enjambres de I2P son pequeños, y cada seeder los hace más rápidos
  para todos.
- **Usa una identidad persistente** para compartir a largo plazo (los trackers y los peers
  te recuerdan; tus sesiones pueden relacionarse entre sí, pero nunca con tu IP).
- **Abre el puerto del router** en el router de tu casa, si puedes. Ese puerto es de i2pd,
  no de Torrente.
- El perfil *Equilibrado* (2 saltos) es un compromiso razonable. *Rápido* (1 salto) es
  bastante menos anónimo. La pantalla de Ajustes explica cada compromiso.

## Capturas

| Lista de torrents | Detalle de un torrent (peers) |
|---|---|
| <img src="docs/assets/main.png" alt="Lista de torrents con progreso, velocidades, peers y estado" width="440"> | <img src="docs/assets/detail.png" alt="Detalle de un torrent con sus peers de I2P" width="440"> |
| **Cuarentena** | **Asistente de primer arranque** |
| <img src="docs/assets/quarantine.png" alt="Pantalla de cuarentena con un archivo sospechoso retenido para revisarlo" width="440"> | <img src="docs/assets/wizard.png" alt="Asistente de primer arranque explicando cómo protege Torrente la privacidad" width="440"> |

## Preguntas frecuentes

<details>
<summary><b>¿Puedo descargar cualquier torrent?</b></summary>

Solo torrents con peers en I2P. Un enjambre que solo existe en internet normal no tiene a
nadie con quien Torrente pueda hablar, por diseño. Busca contenido en trackers I2P y en
sitios `.i2p` (la pantalla de búsqueda consulta algunos), o comparte el tuyo.
</details>

<details>
<summary><b>¿Por qué I2P y no Tor?</b></summary>

Tor no se diseñó para BitTorrent, y el Tor Project pide que no se use para compartir
archivos porque sobrecarga la red. I2P se creó para tráfico entre pares y tiene su propio
ecosistema BitTorrent: trackers, una DHT y otros clientes. Torrente solo usa Tor para las
consultas de hash opcionales y para las actualizaciones, que son peticiones HTTPS pequeñas.
</details>

<details>
<summary><b>¿Tengo que abrir puertos?</b></summary>

No. I2P funciona detrás de NAT y cortafuegos. Abrir el puerto del router I2P (no el de
Torrente; Torrente no abre ningún puerto de escucha hacia la red) puede mejorar la
velocidad.
</details>

<details>
<summary><b>¿Puedo usar mi propio router I2P?</b></summary>

Sí. Activa el puente SAM en i2pd (`sam.enabled = true`) o en Java I2P (*Servicios I2P →
SAM application bridge*). Después elígelo en el asistente o ejecuta
`torrente --sam 127.0.0.1:7656`.
</details>

<details>
<summary><b>¿De verdad es lento?</b></summary>

Más lento que un cliente normal, sí. Consulta [Velocidad](#velocidad-qué-esperar) para ver
cifras honestas y consejos. Compartir y dejar Torrente funcionando es lo que más ayuda.
</details>

<details>
<summary><b>¿Qué guarda Torrente y dónde?</b></summary>

La configuración, el estado y la caché están en tu perfil de usuario: `~/.config/torrente` y
`~/.local/share/torrente` en Linux, `~/Library/Application Support/org.Torrente.torrente`
en macOS y `%APPDATA%\Torrente\torrente` en Windows. Define `TORRENTE_HOME` para tenerlo
todo en una sola carpeta. No hay logs salvo que los actives. El estado se puede cifrar, y
la opción "no guardar historial" olvida los torrents terminados al salir.
</details>

<details>
<summary><b>Algo no funciona. ¿Qué hago?</b></summary>

Ejecuta `torrente doctor`. Comprueba la configuración, las carpetas, los permisos, el
router, el puente SAM, los puertos, ClamAV y más, y muestra una solución para cada problema
que encuentra.
</details>

<details>
<summary><b>¿Cómo lo desinstalo?</b></summary>

Borra el binario `torrente` y la carpeta del router (`~/.local/bin/torrente` y
`~/.local/libexec/torrente`, o `%LOCALAPPDATA%\Programs\Torrente`), o usa tu gestor de
paquetes. Después borra las carpetas de datos indicadas arriba.
</details>

## Compilar desde el código fuente

Necesitas Rust 1.92 o posterior. En Linux también necesitas `libdbus-1-dev` y `pkg-config`
(para el llavero del sistema).

```sh
git clone https://github.com/NUXX-G/torrente
cd torrente
cargo build --release -p torrente
./target/release/torrente --version
```

Después pon un binario `i2pd` junto a `torrente` (con la carpeta `certificates` de i2pd),
instala i2pd desde los paquetes de tu sistema o usa un router existente con `--sam`.

Tests: `cargo test --workspace`. Para los tests contra un router real, el test de fugas, el
fuzzing y el proceso de publicación, consulta [CONTRIBUTING.md](CONTRIBUTING.md) y
[docs/RELEASING.md](docs/RELEASING.md).

## Contribuir, seguridad y licencia

- Las contribuciones son bienvenidas. Lee [CONTRIBUTING.md](CONTRIBUTING.md) y el
  [Código de conducta](CODE_OF_CONDUCT.md).
- ¿Has encontrado una vulnerabilidad? Repórtala en privado, como se explica en
  [SECURITY.md](SECURITY.md).
- Los cambios se recogen en [CHANGELOG.md](CHANGELOG.md). Las decisiones de diseño están en
  [DECISIONS.md](DECISIONS.md).
- Torrente se publica bajo la [licencia MIT](LICENSE). Los archivos de cada versión
  incluyen i2pd bajo su licencia BSD-3-Clause. Consulta [THIRD-PARTY.md](THIRD-PARTY.md).

## Aviso legal

Torrente es una herramienta de privacidad. Úsala respetando las leyes de tu país y los
derechos de autor. El proyecto no fomenta la piratería: comparte contenido que sea tuyo o
cuyos autores permitan compartir, como software libre, obras de dominio público y
contenido con licencia Creative Commons. Los autores no se hacen responsables del uso que
se haga de Torrente.
