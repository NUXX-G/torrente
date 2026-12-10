<p align="right"><a href="README.md">English</a> · <b>Español</b></p>

<p align="center">
  <img src="docs/assets/logo.svg" alt="Logo de Torrente: unas gafas de sol de aviador" width="260">
</p>

<h1 align="center">Torrente</h1>

<p align="center">
  <b>Un cliente BitTorrent privado para la terminal.<br>
  I2P primero. La red normal solo para los torrents que elijas, por la ruta que elijas.</b>
</p>

<p align="center">
  <a href="https://github.com/NUXX-G/torrente/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/NUXX-G/torrente/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/NUXX-G/torrente/releases/latest"><img alt="Última versión" src="https://img.shields.io/github/v/release/NUXX-G/torrente?sort=semver&color=e8873a"></a>
  <a href="LICENSE"><img alt="Licencia: MIT" src="https://img.shields.io/badge/licencia-MIT-blue"></a>
  <img alt="Plataformas: Linux, Windows, macOS" src="https://img.shields.io/badge/plataformas-Linux%20%7C%20Windows%20%7C%20macOS-555">
  <img alt="Escrito en Rust" src="https://img.shields.io/badge/rust-1.92%2B-b7410e?logo=rust">
</p>

La mayoría de los clientes BitTorrent muestran tu dirección IP a todos los pares de un
enjambre, y cualquiera puede recopilarla. Torrente está hecho para darte la mayor
privacidad y seguridad posibles sin dejar de descargar lo que le pides.

Cada torrent empieza en [I2P](https://geti2p.net/), una red anónima en la que los pares y
los trackers solo ven una dirección I2P. Pero I2P es pequeña, y muchos torrents no tienen
a nadie allí. Cuando un torrent pasa un minuto sin encontrar a nadie en I2P, Torrente te
**pregunta** si quieres pasar ese torrent, y solo ese, a la red normal. Te explica qué
revela el cambio y por qué ruta iría: directa (mejor a través de tu VPN), un proxy SOCKS5
o Tor. Nada cambia de red sin tu respuesta. Cada red tiene su propio kill switch: si su
conexión se cae, su tráfico se detiene hasta que vuelva.

Cuando cierras Torrente, no queda nada suyo funcionando: ni servicios en segundo plano, ni
icono en la bandeja, ni arranque automático, ni puertos abiertos.

Se instala con un solo comando, se configura con un asistente breve, incluye su propio
router I2P ([i2pd](https://i2pd.website/)) y pone en cuarentena cada descarga terminada
hasta comprobar que no contiene malware.

<p align="center">
  <img src="docs/assets/demo.gif" alt="La interfaz de terminal de Torrente: lista de torrents, pestañas de detalle, añadir un enlace magnet y la pantalla de ayuda" width="900">
</p>

> La animación y las capturas salen de la interfaz real de Torrente con datos de ejemplo
> inventados. Se generan desde [`docs/tapes`](docs/tapes) con
> [VHS](https://github.com/charmbracelet/vhs).

---

## Contenido

- [Características](#características)
- [Comparativa](#comparativa)
- [Instalación](#instalación)
- [Inicio rápido](#inicio-rápido)
- [Cómo funciona la privacidad](#cómo-funciona-la-privacidad)
- [La red normal](#la-red-normal)
- [Seguridad](#seguridad)
- [Velocidad: qué esperar](#velocidad-qué-esperar)
- [Capturas](#capturas)
- [Preguntas frecuentes](#preguntas-frecuentes)
- [Compilar desde el código fuente](#compilar-desde-el-código-fuente)
- [Contribuir, seguridad y licencia](#contribuir-seguridad-y-licencia)
- [Aviso legal](#aviso-legal)

## Características

- **I2P primero.** Cada torrent empieza en I2P: las conexiones con pares, los anuncios a
  trackers y los mensajes DHT pasan por el puente SAM del router I2P. Mientras un torrent
  está en I2P no usa ningún tracker de internet, ningún par por IP ni ninguna consulta DNS.
- **La red normal, cuando tú la eliges.** Un torrent sin pares en I2P recibe una única
  oferta para pasar a la red normal. También puedes cambiar cualquier torrent de red, en
  los dos sentidos, con una tecla (`n`) o con `torrente net`. Cada torrent usa una sola red
  a la vez.
- **Tu ruta en la red normal.** Directa, atada a la dirección de tu VPN (el tráfico se
  detiene si la VPN desaparece), por un proxy SOCKS5 o por Tor. Las conexiones van cifradas
  (MSE), las direcciones de la red local se rechazan y la identidad que se usa allí es
  distinta de la de I2P.
- **Kill switch en cada red, siempre activo.** Si cae la sesión I2P, se detiene el tráfico
  de I2P. Si falla la ruta de la red normal (VPN caída, proxy sin respuesta, Tor sin
  conectar), se detiene el suyo. No se puede desactivar.
- **Nada en segundo plano.** La red normal solo se abre mientras algún torrent la usa y se
  cierra sola poco después. Al cerrar Torrente se cierran con él el router que arrancó y
  todos los puertos, aunque simplemente cierres la ventana del terminal. Sin servicios ni
  arranque automático.
- **Todo incluido.** El router I2P viene con Torrente. También puedes usar tu propio i2pd
  o I2P Java.
- **Cuarentena para las descargas.** Los archivos terminados se comprueban antes de llegar
  a tu carpeta: tipo de archivo (ejecutables disfrazados, dobles extensiones, contenido que
  no coincide con el nombre), ClamAV si está instalado y consultas en línea opcionales que
  envían **solo los hashes**, por Tor. Torrente nunca abre ni ejecuta lo que descarga.
- **Perfiles de túnel.** *Máximo anonimato* (3 saltos) es el predeterminado. También hay
  *Equilibrado* y *Rápido*, y Torrente te avisa de lo que pierdes con ellos.
- **Identidad a tu elección.** Por defecto tienes una dirección I2P nueva en cada arranque,
  así que tus sesiones no se pueden relacionar. Puedes elegir una identidad persistente
  para compartir a largo plazo.
- **Privacidad local.** Sin registros por defecto. El estado local (lista de torrents,
  identidad, caché de análisis) se puede cifrar con contraseña (Argon2id +
  XChaCha20-Poly1305).
- **Cliente completo.** Enlaces magnet, archivos `.torrent`, elegir qué archivos descargar
  antes de empezar, PEX, DHT, prioridades de archivo, descarga secuencial, cola, límites de
  ratio y de tiempo de siembra, límites de velocidad por torrent y globales, y creación de
  torrents.
- **Automatización.** Feeds RSS `.i2p` con reglas de descarga, búsqueda en fuentes `.i2p` y
  un programador de límites de velocidad y pausas por día y hora.
- **Control remoto por I2P** (desactivado por defecto). Páginas web sencillas, sin
  JavaScript, servidas en su propia dirección I2P y protegidas con contraseña.
- **Interfaz de terminal** en español e inglés, con ratón, teclas vim, modo ASCII y
  arrastrar y soltar archivos `.torrent` y enlaces magnet, además de subcomandos para
  scripts (`torrente add`, `list`, `status --json`…).
- **Cero telemetría.** Torrente nunca busca actualizaciones por su cuenta. `torrente update`
  solo se ejecuta cuando lo pides, va por Tor y verifica una firma antes de reemplazar nada.

## Comparativa

Es una comparación general con configuraciones típicas, no un análisis de ningún programa
concreto. Comprueba cómo se comporta tu propio cliente.

| | Cliente BitTorrent típico | Cliente típico con I2P activado | **Torrente** |
|---|---|---|---|
| Dónde empieza un torrent | Red normal | Según los ajustes; los modos "mixtos" usan las dos a la vez | **I2P** |
| Tu IP visible para pares y trackers | Siempre | A menudo, en los modos mixtos | **Solo en los torrents que pasas a la red normal**, tras un aviso, y entonces solo la dirección de la ruta que elegiste |
| Las dos redes en un mismo torrent | — | Habitual en los modos mixtos | **Nunca**: una red por torrent, con identidades separadas |
| Kill switch | Rara vez integrado | Normalmente no integrado | **Uno por red, siempre activo** |
| Sigue funcionando al cerrarlo | A menudo (bandeja, arranque automático) | A menudo | **Nunca** |
| Conexiones cifradas en la red normal | Opcionales | Opcionales | **Preferidas por defecto**; se pueden exigir |
| Cuarentena y análisis de malware | Raro | Raro | **Cada descarga**: tipo de archivo, ClamAV, consultas opcionales de hashes por Tor |
| Búsqueda de actualizaciones | A menudo automática | A menudo automática | **Solo manual**, por Tor y firmada |
| Velocidad | Rápida | Rápida fuera de I2P, más lenta dentro | Velocidad de I2P en I2P; velocidad normal en la red normal (ver [Velocidad](#velocidad-qué-esperar)) |

## Instalación

Cada versión está firmada con [minisign](https://jedisct1.github.io/minisign/). Los scripts
de instalación comprueban la firma y el SHA-256 de la descarga **antes** de instalar nada.
No necesitan permisos de administrador y no cambian nada más en tu sistema.

### Linux y macOS

```sh
curl -fsSL https://raw.githubusercontent.com/NUXX-G/torrente/main/install.sh | sh
```

Instala `torrente` en `~/.local/bin` y su router I2P en `~/.local/libexec/torrente`.

<details>
<summary>¿Prefieres leer antes el script? (recomendado)</summary>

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

Instala en `%LOCALAPPDATA%\Programs\Torrente` y añade esa carpeta a tu PATH de usuario.

<details>
<summary>¿Prefieres leer antes el script? (recomendado)</summary>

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
| Windows (winget) | `winget install Torrente.Torrente` (en revisión en winget-pkgs; mientras tanto, usa Scoop o el script de instalación). Instala solo Torrente: para I2P añade el router con `winget install PurpleI2P.i2pd` (lee la nota sobre antivirus más abajo) |
| Debian, Ubuntu | descarga `torrente_<versión>_amd64.deb` (o `arm64`) de [Releases](https://github.com/NUXX-G/torrente/releases) y ejecuta `sudo apt install ./torrente_*.deb` |
| Fedora, openSUSE | descarga el `.rpm` de [Releases](https://github.com/NUXX-G/torrente/releases) y ejecuta `sudo dnf install ./torrente-*.rpm` |
| Rust (cargo) | `cargo install --locked --git https://github.com/NUXX-G/torrente torrente` |

> Con `cargo install` solo obtienes el binario `torrente`. Para I2P también necesitas un
> router: instala i2pd desde los paquetes de tu sistema o activa SAM en I2P Java. El
> asistente lo detecta en el primer arranque.

### Verificar una descarga

Si descargas una versión a mano, compruébala antes de ejecutarla. Necesitas `SHA256SUMS`,
`SHA256SUMS.minisig` y tu archivo, de la
[página de versiones](https://github.com/NUXX-G/torrente/releases):

```sh
minisign -Vm SHA256SUMS -P RWQlCg0MeTkS8/GRjaS3JzuPogfw3xyeatJJ+Cr8oOG8cqc3M8SflDNu
sha256sum -c SHA256SUMS --ignore-missing     # macOS: shasum -a 256 -c SHA256SUMS --ignore-missing
```

El *comentario de confianza* de la firma muestra la versión (`torrente X.Y.Z`). Está cubierto
por la firma, así que una versión antigua no puede hacerse pasar por una nueva.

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
- Algunos antivirus, entre ellos Seguridad de Windows, marcan **i2pd** como "programa
  potencialmente no deseado" porque es un router de red. Torrente incluye la versión oficial
  de i2pd, verificada con su SHA-512 publicado. Si confías en él, permítelo en *Seguridad de
  Windows → Protección antivirus y contra amenazas → Historial de protección*. Sin router,
  I2P queda detenido, pero puedes pasar torrents a la red normal.

## Inicio rápido

1. Ejecuta **`torrente`**. La primera vez, un asistente breve te pregunta el idioma, explica
   cómo se protege tu privacidad, encuentra o arranca el router I2P y te pide la carpeta de
   descargas y el perfil de túnel.
2. Espera a que aparezca **`I2P: listo`** en la barra de estado. En el primer arranque el
   router necesita unos minutos para integrarse en la red. Los siguientes arranques son
   mucho más rápidos.
3. Pulsa **`a`** y pega un enlace magnet (o la ruta de un archivo `.torrent`, o una
   dirección `.torrent` en `.i2p`), o simplemente arrastra un archivo `.torrent` a la
   ventana. Si tiene varios archivos, elige los que quieres y pulsa **Intro**.
4. Si nadie lo tiene en I2P, al cabo de un minuto Torrente te pregunta si quieres pasarlo a
   la red normal. Lee qué muestra de ti la ruta y decide.

Desde la línea de comandos:

```sh
torrente daemon                          # sin interfaz, en este terminal, hasta Ctrl+C o `torrente stop`
torrente add "magnet:?xt=urn:btih:…"     # añadir a la instancia en marcha (interfaz o daemon)
torrente add --only 1,3 archivo.torrent  # solo algunos de sus archivos (`torrente files` los lista)
torrente list                            # qué se está descargando y en qué red
torrente net <torrent> clear             # pasar un torrent a la red normal (`i2p` para volver)
torrente status                          # router, kill switches, red normal y velocidades
torrente doctor                          # diagnostica problemas, con una solución para cada uno
```

Teclas principales: `↑/↓` seleccionar · `1`–`5` pestañas de detalle · `p` pausar ·
`d` quitar · `n` red · `s` secuencial · `F1`–`F6` (o `Alt+1`–`6`) pantallas ·
`t` perfil de túnel · `?` ayuda · `q` salir.

## Cómo funciona la privacidad

```mermaid
flowchart LR
    subgraph PC["Tu equipo"]
        T["Torrente"] -- "puente SAM (solo local)" --> R["Router I2P (i2pd)"]
        T -. "solo los torrents que cambiaste, solo mientras funcionan" .-> C["La ruta que elegiste:<br/>directa / VPN, proxy SOCKS5 o Tor"]
    end
    R == "túnel de salida: 3 saltos cifrados" ==> N(("Red I2P"))
    N == "túnel de entrada del par: 3 saltos" ==> P["Par o tracker de I2P<br/>(solo ve una dirección I2P)"]
    C == "BitTorrent cifrado (MSE)" ==> Q["Par o tracker de la red normal<br/>(ve la dirección de la ruta)"]
```

**En I2P** (todos los torrents, hasta que decidas otra cosa):

- Torrente solo habla con el router I2P de tu propio equipo, a través de su interfaz SAM.
  No abre ninguna conexión con un par, un tracker o un servidor DNS.
- El router envuelve tu tráfico en capas de cifrado y lo envía por **túneles** formados por
  otros routers I2P. Cada uno solo conoce el salto anterior y el siguiente. El par del otro
  extremo también se oculta tras sus propios túneles.
- Los pares y los trackers ven un **destino** I2P (una dirección criptográfica larga) en
  lugar de tu IP. Por defecto es nuevo en cada arranque, así que tus sesiones no se pueden
  relacionar.
- Si el router o la sesión fallan, el **kill switch** de I2P detiene todo su tráfico. Un
  torrent nunca pasa a la red normal por su cuenta.
- Un **test de fugas** automático ([`scripts/leak-test.sh`](scripts/leak-test.sh), que se
  ejecuta en CI) registra cada paquete que envía Torrente mientras descarga por I2P, y falla
  si uno solo va a otro sitio que no sea el puerto SAM del router.

**Entre las dos redes:** un torrent usa una sola red a la vez. Al cambiarlo, primero se
cierran todas sus conexiones. En la red normal usa otro identificador de par y otra clave
de tracker, y no ofrece nada que mencione I2P. Desde la red normal nadie puede saber
siquiera si tienes un torrent abierto en I2P: un saludo para él falla exactamente igual
que uno para un torrent que no tienes.

Fuera de BitTorrent, las únicas conexiones son las consultas antimalware **opcionales** por
hash y `torrente update`, que es **manual**. Las dos están apagadas hasta que las usas, y
las dos van por Tor por defecto.

## La red normal

Con los torrents que pasas a ella, Torrente es tan cuidadoso como la red normal permite:

| Ruta (`[clearnet] route`) | Lo que ven pares y trackers | Conexiones entrantes, DHT, trackers UDP | Velocidad |
|---|---|---|---|
| `direct` | tu IP, o la de tu VPN si la usas | sí | completa |
| `direct` + `bind_address` (la dirección de tu VPN) | la IP de tu VPN; **si la VPN desaparece, el tráfico se detiene** | sí | completa |
| `proxy` (SOCKS5, por ejemplo el de tu proveedor de VPN) | la IP del proxy; los nombres los resuelve el proxy | no (solo TCP) | buena |
| `tor` | la IP de una salida de Tor | no (solo TCP) | lenta; algunos pares rechazan Tor |

La ruta se elige y se cambia en la pantalla de Ajustes (`F6`, teclas `c` y `x`) o en el
archivo de configuración. En todas las rutas:

- **Conexiones cifradas** (Message Stream Encryption, lo que hablan los clientes
  habituales): quien vigile tu línea no ve ni el contenido ni el torrent de una conexión.
  Es ocultación, no anonimato: el par sigue viendo la dirección. `encryption = "require"`
  rechaza a los pares que no pueden cifrar (menos pares); lo predeterminado es preferir el
  cifrado.
- **Identidad separada:** un identificador de par aleatorio sin nombre ni versión del
  cliente, y una clave de tracker y un nodo DHT propios, todos nuevos en cada arranque.
- **Nada de red local:** las direcciones privadas, de loopback y de enlace local, y nombres
  como `localhost` o `nas.lan`, se rechazan para pares y trackers.
- **Nada abierto por tu cuenta:** sin redirección de puertos UPnP ni NAT-PMP, sin
  descubrimiento de pares en la red local. El puerto de escucha es aleatorio y solo existe
  mientras algún torrent usa la red normal.
- **Kill switch:** con una dirección atada, un proxy o Tor, el tráfico se detiene mientras
  la ruta no funcione, y mientras tanto no se resuelve ningún nombre.

Lo que la red normal no puede ocultar: con la ruta directa, tu proveedor ve que usas
BitTorrent y, por las peticiones a la DHT y a los trackers, qué torrents; y en esa ruta los
nombres de los trackers se resuelven con el DNS de tu sistema. Usa una VPN, la ruta del
proxy o Tor si eso te importa.

## Seguridad

**Cuarentena.** Las descargas se escriben en una carpeta de cuarentena. Cuando un torrent
termina, se calcula el hash de cada archivo y se comprueba:

- **Tipo de archivo** (siempre activo, sin conexión): extensiones peligrosas, dobles
  extensiones como `video.mp4.exe`, contenido que no coincide con el nombre (comprobado por
  sus bytes mágicos), ejecutables en un torrent de "vídeo" o "música", archivos
  comprimidos con contraseña.
- **ClamAV** (activo por defecto si está instalado): local, sin red.
- **Consultas en línea** (desactivadas por defecto): VirusTotal, MalwareBazaar, Hybrid
  Analysis y MetaDefender, consultados **solo por hash**, por Tor. Los archivos nunca se
  suben, y Torrente no tiene ninguna opción para subirlos.

Los archivos limpios pasan a tu carpeta de descargas. Los calificados como *sospechosos* o
*maliciosos* se quedan en cuarentena, con una alerta, hasta que los borres, los mantengas
allí o los liberes con una confirmación explícita. *Desconocido* no significa *limpio*.

**Actualizaciones firmadas.** `torrente update` descarga por Tor (o desde un espejo
`.i2p`). Comprueba la firma minisign y el SHA-256 antes de reemplazar el binario, y rechaza
versiones anteriores.

**Motor reforzado.** Todo el código es Rust seguro (`#![forbid(unsafe_code)]` en cada
crate). Los analizadores de red tienen límites de tamaño estrictos y se someten a fuzzing
continuo. Las rutas de los archivos descargados se sanean para que un torrent no pueda
escribir fuera de su carpeta. Los pares que envían datos incorrectos se bloquean.

**Nada se queda atrás.** Cerrar la ventana, cerrar la sesión o apagar el equipo detiene
Torrente como es debido. Si alguna vez se le mata a la fuerza, el siguiente arranque
detiene el router que había arrancado, tras comprobar que ese proceso es de verdad ese
router.

### Modelo de amenazas (resumen)

**Torrente te protege de:**
- que los pares, los trackers o cualquiera que observe un enjambre conozcan tu dirección
  IP, en todos los torrents que están en I2P;
- que tu proveedor de internet vea *qué* descargas en I2P o *con quién* intercambias datos
  allí (sí puede ver que usas I2P);
- que se relacione tu actividad en I2P con tu IP a través de la red normal;
- fugas accidentales: un torrent que pase a la red normal sin tu permiso, una VPN o un
  proxy que se caen, un fallo del router, puertos que se quedan abiertos tras cerrarlo;
- ejecutar por accidente malware disfrazado.

**Torrente no te protege de:**
- la naturaleza de la red normal: en los torrents que pasas a ella, los pares ven la
  dirección de la ruta que elegiste (tu propia IP en la ruta directa sin VPN);
- un equipo comprometido, o el malware que decidas sacar de la cuarentena y abrir;
- un adversario capaz de observar gran parte de la red I2P o tu propia conexión durante
  mucho tiempo (los ataques de tiempo y correlación son un límite conocido de las redes
  anónimas de baja latencia);
- delatarte por el contenido que compartes: nombres de archivo, metadatos dentro de los
  archivos o torrents que creas;
- los perfiles de túnel *Rápido* o personalizados, que cambian anonimato por velocidad
  (Torrente te avisa);
- la ley: el anonimato no convierte en legal compartir algo ilegal.

## Velocidad: qué esperar

**En I2P**, cada pieza viaja por varios saltos cifrados en routers voluntarios. Espera
**desde decenas hasta unos cientos de KiB/s por torrent**, según cuántos pares I2P tenga el
enjambre y lo sanos que estén los túneles. Es el precio del anonimato. Para ganar velocidad
sin perder privacidad:

- **Mantén Torrente abierto** mientras descargas. Un router que sigue conectado construye
  mejores túneles, y su base de datos de red se conserva entre ejecuciones, así que los
  siguientes arranques son rápidos.
- **Comparte ancho de banda con la red I2P.** Lo predeterminado es generoso a propósito:
  los routers que contribuyen consiguen mejores túneles.
- **Siembra.** Los enjambres de I2P son pequeños, y cada sembrador los hace más rápidos
  para todos.
- **Usa una identidad persistente** para sembrar a largo plazo (los trackers y los pares te
  recuerdan; tus sesiones se pueden relacionar entre sí, pero nunca con tu IP).
- **Abre el puerto del router** en el router de tu casa, si puedes. Ese puerto es de i2pd.
- El perfil *Equilibrado* (2 saltos) es un compromiso razonable. *Rápido* (1 salto) es
  bastante menos anónimo. La pantalla de Ajustes explica cada compromiso.

**En la red normal**, la velocidad es la de cualquier cliente con la ruta directa o la del
proxy, y mucho menor por Tor. Aceptar conexiones entrantes (lo predeterminado en la ruta
directa) es lo que más ayuda.

## Capturas

| Lista de torrents | Detalle de un torrent (pares) |
|---|---|
| <img src="docs/assets/main.png" alt="Lista de torrents con progreso, velocidades, pares y estado" width="440"> | <img src="docs/assets/detail.png" alt="Detalle de un torrent con sus pares I2P" width="440"> |
| **Cuarentena** | **Asistente del primer arranque** |
| <img src="docs/assets/quarantine.png" alt="Pantalla de cuarentena con un archivo sospechoso retenido para revisión" width="440"> | <img src="docs/assets/wizard.png" alt="Asistente del primer arranque explicando cómo protege Torrente la privacidad" width="440"> |

## Preguntas frecuentes

<details>
<summary><b>¿Puedo descargar cualquier torrent?</b></summary>

Sí. Los torrents con pares en I2P se descargan allí, de forma privada. Para el resto,
Torrente te ofrece la red normal tras un minuto sin pares, y tú decides, torrent a
torrent, y por qué ruta.
</details>

<details>
<summary><b>¿Usará Torrente alguna vez la red normal sin preguntar?</b></summary>

No. Un torrent solo cambia de red cuando aceptas la oferta, pulsas `n` o ejecutas
`torrente net`. Los torrents que cambias se quedan allí (también tras reiniciar) hasta que
los devuelvas. Puedes desactivar la oferta (`[clearnet] offer_after_secs = 0`, o `o` en la
pantalla de Ajustes).
</details>

<details>
<summary><b>¿Por qué I2P primero, y Tor solo como ruta?</b></summary>

I2P se diseñó para el tráfico entre pares y tiene su propio ecosistema BitTorrent:
trackers, una DHT y otros clientes. Tor no se diseñó para BitTorrent, y el Proyecto Tor
pide que no se use para compartir archivos porque sobrecarga la red. Por eso Tor está
disponible para quien lo necesite en la red normal, con sus límites explicados, y para las
pequeñas peticiones opcionales (consultas de hashes, actualizaciones).
</details>

<details>
<summary><b>¿Tengo que abrir puertos?</b></summary>

No. I2P funciona detrás de NAT y cortafuegos; abrir el puerto del router I2P puede mejorar
su velocidad. En la red normal, Torrente escucha en un puerto aleatorio solo mientras algún
torrent la usa, y nunca le pide a tu router que lo abra.
</details>

<details>
<summary><b>¿Sigue funcionando algo después de cerrarlo?</b></summary>

No. No hay servicios ni arranque automático. `torrente daemon` funciona en el terminal
desde el que lo lanzas, hasta Ctrl+C o `torrente stop`. Al cerrar Torrente se detiene el
router que arrancó y se cierran todos los puertos.
</details>

<details>
<summary><b>¿Puedo usar mi propio router I2P?</b></summary>

Sí. Activa el puente SAM en i2pd (`sam.enabled = true`) o en I2P Java (*I2P Services →
SAM application bridge*). Después elígelo en el asistente o ejecuta
`torrente --sam 127.0.0.1:7656`.
</details>

<details>
<summary><b>¿De verdad es lento?</b></summary>

En I2P, más lento que un cliente normal, sí. En [Velocidad](#velocidad-qué-esperar) tienes
cifras honestas y consejos. En la red normal, va tan rápido como la ruta que elijas.
</details>

<details>
<summary><b>¿Qué guarda Torrente, y dónde?</b></summary>

La configuración, el estado y la caché están en tu perfil de usuario: `~/.config/torrente` y
`~/.local/share/torrente` en Linux, `~/Library/Application Support/org.Torrente.torrente`
en macOS y `%APPDATA%\Torrente\torrente` en Windows. Define `TORRENTE_HOME` para guardarlo
todo en una sola carpeta. No hay registros salvo que los actives. El estado se puede cifrar,
y la opción "no guardar historial" olvida los torrents terminados al salir.
</details>

<details>
<summary><b>Algo no funciona. ¿Qué hago?</b></summary>

Ejecuta `torrente doctor`. Comprueba la configuración, las carpetas, los permisos, el
router, el puente SAM, la ruta de la red normal, los puertos, ClamAV y más, e indica una
solución para cada problema que encuentra.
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

Después coloca un binario `i2pd` junto a `torrente` (con la carpeta `certificates` de
i2pd), instala i2pd desde los paquetes de tu sistema o usa un router existente con `--sam`.

Tests: `cargo test --workspace`. Para los tests con un router real, el test de fugas, el
fuzzing y el proceso de publicación, consulta [CONTRIBUTING.md](CONTRIBUTING.md) y
[docs/RELEASING.md](docs/RELEASING.md).

## Contribuir, seguridad y licencia

- Las contribuciones son bienvenidas. Lee [CONTRIBUTING.md](CONTRIBUTING.md) y el
  [Código de conducta](CODE_OF_CONDUCT.md).
- ¿Has encontrado una vulnerabilidad? Comunícala en privado, como se explica en
  [SECURITY.md](SECURITY.md).
- Los cambios están en [CHANGELOG.md](CHANGELOG.md). Las decisiones de diseño, en
  [DECISIONS.md](DECISIONS.md).
- Torrente se publica con [licencia MIT](LICENSE). Los archivos de cada versión incluyen
  i2pd con su licencia BSD-3-Clause. Consulta [THIRD-PARTY.md](THIRD-PARTY.md).

## Aviso legal

Torrente es una herramienta de privacidad. Úsala de acuerdo con las leyes de tu país y
respeta los derechos de autor. El proyecto no fomenta la piratería: comparte contenido que
sea tuyo o que sus autores permitan compartir, como software libre, obras de dominio
público y contenido Creative Commons. Los autores no se hacen responsables del uso que se
haga de Torrente.
