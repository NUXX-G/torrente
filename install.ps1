# Torrente installer for Windows (no administrator rights needed).
#
#   irm https://raw.githubusercontent.com/<USUARIO>/torrente/main/install.ps1 | iex
#
# Or, to read it first (recommended):
#   irm https://raw.githubusercontent.com/<USUARIO>/torrente/main/install.ps1 -OutFile install.ps1
#   notepad install.ps1; powershell -ExecutionPolicy Bypass -File install.ps1
#
# What it does: downloads the latest release from GitHub, verifies the minisign signature
# of SHA256SUMS with the public key below (with minisign.exe if installed, otherwise with
# the small verifier included here: Ed25519 per RFC 8032 and BLAKE2b per RFC 7693) and the
# SHA-256 of the archive, and only then copies torrente.exe, i2pd.exe and i2pd's reseed
# certificates into %LOCALAPPDATA%\Programs\Torrente and adds that folder to your user PATH.
#
# Note: this download is a normal HTTPS connection to GitHub (it is not routed through Tor).
# Environment: TORRENTE_INSTALL_DIR, TORRENTE_VERSION (e.g. 0.1.0).

$TorrenteRepo = '<USUARIO>/torrente'
$TorrentePublicKey = 'RWQlCg0MeTkS8/GRjaS3JzuPogfw3xyeatJJ+Cr8oOG8cqc3M8SflDNu'

$TorrenteVerifier = @'
using System;
using System.Numerics;
using System.Security.Cryptography;
using System.Text;

public static class TorrenteMinisign {
    // ---- BLAKE2b-512 (RFC 7693) ----
    static readonly ulong[] IV = {
        0x6A09E667F3BCC908UL, 0xBB67AE8584CAA73BUL, 0x3C6EF372FE94F82BUL, 0xA54FF53A5F1D36F1UL,
        0x510E527FADE682D1UL, 0x9B05688C2B3E6C1FUL, 0x1F83D9ABFB41BD6BUL, 0x5BE0CD19137E2179UL };
    static readonly byte[,] SIGMA = {
        {0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15}, {14,10,4,8,9,15,13,6,1,12,0,2,11,7,5,3},
        {11,8,12,0,5,2,15,13,10,14,3,6,7,1,9,4}, {7,9,3,1,13,12,11,14,2,6,5,10,4,0,15,8},
        {9,0,5,7,2,4,10,15,14,1,11,12,6,8,3,13}, {2,12,6,10,0,11,8,3,4,13,7,5,15,14,1,9},
        {12,5,1,15,14,13,4,10,0,7,6,3,9,2,8,11}, {13,11,7,14,12,1,3,9,5,0,15,4,8,6,2,10},
        {6,15,14,9,11,3,0,8,12,2,13,7,1,4,10,5}, {10,2,8,4,7,6,1,5,15,11,9,14,3,12,13,0},
        {0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15}, {14,10,4,8,9,15,13,6,1,12,0,2,11,7,5,3} };

    static ulong Rot(ulong x, int n) { return (x >> n) | (x << (64 - n)); }

    static void G(ulong[] v, int a, int b, int c, int d, ulong x, ulong y) {
        v[a] = v[a] + v[b] + x; v[d] = Rot(v[d] ^ v[a], 32);
        v[c] = v[c] + v[d];     v[b] = Rot(v[b] ^ v[c], 24);
        v[a] = v[a] + v[b] + y; v[d] = Rot(v[d] ^ v[a], 16);
        v[c] = v[c] + v[d];     v[b] = Rot(v[b] ^ v[c], 63);
    }

    static ulong Le64(byte[] b, int o) {
        ulong r = 0;
        for (int i = 7; i >= 0; i--) r = (r << 8) | b[o + i];
        return r;
    }

    static void Compress(ulong[] h, byte[] block, ulong t, bool last) {
        ulong[] v = new ulong[16];
        ulong[] m = new ulong[16];
        for (int i = 0; i < 8; i++) { v[i] = h[i]; v[i + 8] = IV[i]; }
        v[12] ^= t;
        if (last) v[14] = ~v[14];
        for (int i = 0; i < 16; i++) m[i] = Le64(block, i * 8);
        for (int i = 0; i < 12; i++) {
            G(v, 0, 4,  8, 12, m[SIGMA[i, 0]],  m[SIGMA[i, 1]]);
            G(v, 1, 5,  9, 13, m[SIGMA[i, 2]],  m[SIGMA[i, 3]]);
            G(v, 2, 6, 10, 14, m[SIGMA[i, 4]],  m[SIGMA[i, 5]]);
            G(v, 3, 7, 11, 15, m[SIGMA[i, 6]],  m[SIGMA[i, 7]]);
            G(v, 0, 5, 10, 15, m[SIGMA[i, 8]],  m[SIGMA[i, 9]]);
            G(v, 1, 6, 11, 12, m[SIGMA[i, 10]], m[SIGMA[i, 11]]);
            G(v, 2, 7,  8, 13, m[SIGMA[i, 12]], m[SIGMA[i, 13]]);
            G(v, 3, 4,  9, 14, m[SIGMA[i, 14]], m[SIGMA[i, 15]]);
        }
        for (int i = 0; i < 8; i++) h[i] ^= v[i] ^ v[i + 8];
    }

    public static byte[] Blake2b512(byte[] data) {
        ulong[] h = (ulong[])IV.Clone();
        h[0] ^= 0x01010000UL ^ 64UL;
        byte[] block = new byte[128];
        int off = 0;
        ulong t = 0;
        while (data.Length - off > 128) {
            Array.Copy(data, off, block, 0, 128);
            off += 128; t += 128;
            Compress(h, block, t, false);
        }
        Array.Clear(block, 0, 128);
        Array.Copy(data, off, block, 0, data.Length - off);
        t += (ulong)(data.Length - off);
        Compress(h, block, t, true);
        byte[] res = new byte[64];
        for (int i = 0; i < 8; i++)
            for (int j = 0; j < 8; j++) res[i * 8 + j] = (byte)(h[i] >> (8 * j));
        return res;
    }

    // ---- Ed25519 verification (RFC 8032, section 6 reference code) ----
    static readonly BigInteger P = BigInteger.Pow(2, 255) - 19;
    static readonly BigInteger Q = BigInteger.Pow(2, 252) + BigInteger.Parse("27742317777372353535851937790883648493");
    static BigInteger Mod(BigInteger x) { BigInteger r = x % P; return r.Sign < 0 ? r + P : r; }
    static BigInteger Inv(BigInteger x) { return BigInteger.ModPow(Mod(x), P - 2, P); }
    static readonly BigInteger D = Mod(-121665 * Inv(121666));
    static readonly BigInteger SqrtM1 = BigInteger.ModPow(2, (P - 1) / 4, P);

    static BigInteger FromLe(byte[] b, int o, int n) {
        byte[] t = new byte[n + 1];
        Array.Copy(b, o, t, 0, n);
        return new BigInteger(t); // trailing zero byte: always non-negative
    }

    static BigInteger[] Add(BigInteger[] p, BigInteger[] q) {
        BigInteger a = Mod((p[1] - p[0]) * (q[1] - q[0]));
        BigInteger b = Mod((p[1] + p[0]) * (q[1] + q[0]));
        BigInteger c = Mod(2 * p[3] * q[3] * D);
        BigInteger d = Mod(2 * p[2] * q[2]);
        BigInteger e = b - a, f = d - c, g = d + c, h = b + a;
        return new BigInteger[] { Mod(e * f), Mod(g * h), Mod(f * g), Mod(e * h) };
    }

    static BigInteger[] Mul(BigInteger s, BigInteger[] p) {
        BigInteger[] q = { 0, 1, 1, 0 };
        while (s > 0) {
            if (!s.IsEven) q = Add(q, p);
            p = Add(p, p);
            s >>= 1;
        }
        return q;
    }

    static bool Equal(BigInteger[] p, BigInteger[] q) {
        return Mod(p[0] * q[2] - q[0] * p[2]).IsZero && Mod(p[1] * q[2] - q[1] * p[2]).IsZero;
    }

    static BigInteger? RecoverX(BigInteger y, int sign) {
        if (y >= P) return null;
        BigInteger x2 = Mod((y * y - 1) * Inv(D * y * y + 1));
        if (x2.IsZero) { if (sign != 0) return null; return BigInteger.Zero; }
        BigInteger x = BigInteger.ModPow(x2, (P + 3) / 8, P);
        if (!Mod(x * x - x2).IsZero) x = Mod(x * SqrtM1);
        if (!Mod(x * x - x2).IsZero) return null;
        if ((int)(x & 1) != sign) x = P - x;
        return x;
    }

    static BigInteger[] Decompress(byte[] s, int o) {
        BigInteger y = FromLe(s, o, 32);
        int sign = (int)(y >> 255);
        y &= (BigInteger.One << 255) - 1;
        BigInteger? x = RecoverX(y, sign);
        if (x == null) return null;
        return new BigInteger[] { x.Value, y, 1, Mod(x.Value * y) };
    }

    static BigInteger[] Base() {
        BigInteger gy = Mod(4 * Inv(5));
        BigInteger gx = RecoverX(gy, 0).Value;
        return new BigInteger[] { gx, gy, 1, Mod(gx * gy) };
    }

    public static bool Ed25519(byte[] pub, byte[] msg, byte[] sig) {
        if (pub.Length != 32 || sig.Length != 64) return false;
        BigInteger[] a = Decompress(pub, 0);
        if (a == null) return false;
        BigInteger[] r = Decompress(sig, 0);
        if (r == null) return false;
        BigInteger s = FromLe(sig, 32, 32);
        if (s >= Q) return false;
        byte[] buf = new byte[64 + msg.Length];
        Array.Copy(sig, 0, buf, 0, 32);
        Array.Copy(pub, 0, buf, 32, 32);
        Array.Copy(msg, 0, buf, 64, msg.Length);
        byte[] hash;
        using (SHA512 sha = SHA512.Create()) hash = sha.ComputeHash(buf);
        BigInteger h = FromLe(hash, 0, 64) % Q;
        return Equal(Mul(s, Base()), Add(r, Mul(h, a)));
    }

    // ---- minisign: returns the trusted comment, or throws ----
    static byte[] Slice(byte[] b, int o, int n) { byte[] r = new byte[n]; Array.Copy(b, o, r, 0, n); return r; }

    public static string Verify(byte[] file, string sigText, string publicKey) {
        byte[] pk = Convert.FromBase64String(publicKey.Trim());
        if (pk.Length != 42 || pk[0] != (byte)'E' || pk[1] != (byte)'d') throw new Exception("bad public key");
        string[] lines = sigText.Replace("\r", "").Split('\n');
        if (lines.Length < 4) throw new Exception("bad signature file");
        byte[] sig = Convert.FromBase64String(lines[1].Trim());
        if (sig.Length != 74 || sig[0] != (byte)'E' || sig[1] != (byte)'D')
            throw new Exception("unsupported signature (only prehashed minisign signatures)");
        for (int i = 2; i < 10; i++)
            if (sig[i] != pk[i]) throw new Exception("signed with another key");
        const string tc = "trusted comment: ";
        if (!lines[2].StartsWith(tc)) throw new Exception("no trusted comment");
        string comment = lines[2].Substring(tc.Length);
        byte[] global = Convert.FromBase64String(lines[3].Trim());
        byte[] key = Slice(pk, 10, 32);
        byte[] s = Slice(sig, 10, 64);
        if (!Ed25519(key, Blake2b512(file), s)) throw new Exception("signature does not match");
        byte[] c = Encoding.UTF8.GetBytes(comment);
        byte[] g = new byte[64 + c.Length];
        Array.Copy(s, 0, g, 0, 64);
        Array.Copy(c, 0, g, 64, c.Length);
        if (!Ed25519(key, g, global)) throw new Exception("trusted comment signature does not match");
        return comment;
    }
}
'@

function Test-TorrenteSignature([string]$File, [string]$SigFile, [string]$PublicKey) {
    # Returns the trusted comment; throws when the signature is not valid.
    $minisign = Get-Command minisign.exe -ErrorAction SilentlyContinue
    if ($minisign) {
        & $minisign.Source -V -q -P $PublicKey -x $SigFile -m $File | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'signature does not match' }
        return ((Get-Content -LiteralPath $SigFile)[2] -replace '^trusted comment: ', '')
    }
    if (-not ('TorrenteMinisign' -as [type])) {
        Add-Type -TypeDefinition $TorrenteVerifier -ReferencedAssemblies System.Numerics
    }
    $bytes = [System.IO.File]::ReadAllBytes($File)
    $sig = [System.IO.File]::ReadAllText($SigFile)
    return [TorrenteMinisign]::Verify($bytes, $sig, $PublicKey)
}

function Install-Torrente {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    if ($TorrenteRepo.Contains('<')) { throw 'this copy of install.ps1 has no repository configured' }
    if (-not [Environment]::Is64BitOperatingSystem) { throw 'Torrente needs 64-bit Windows' }
    $dest = if ($env:TORRENTE_INSTALL_DIR) { $env:TORRENTE_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\Torrente' }
    $base = if ($env:TORRENTE_VERSION) {
        "https://github.com/$TorrenteRepo/releases/download/v$($env:TORRENTE_VERSION.TrimStart('v'))"
    } else { "https://github.com/$TorrenteRepo/releases/latest/download" }
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ("torrente-install-" + [Guid]::NewGuid())
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        Write-Host 'Downloading the signed file list...'
        Invoke-WebRequest -UseBasicParsing "$base/SHA256SUMS" -OutFile "$tmp\SHA256SUMS"
        Invoke-WebRequest -UseBasicParsing "$base/SHA256SUMS.minisig" -OutFile "$tmp\SHA256SUMS.minisig"
        try {
            $comment = Test-TorrenteSignature "$tmp\SHA256SUMS" "$tmp\SHA256SUMS.minisig" $TorrentePublicKey
        } catch {
            throw "the signature of SHA256SUMS is NOT valid ($($_.Exception.Message)). Nothing was installed. Please report this."
        }
        if ($comment -notmatch '^torrente (\d+\.\d+\.\d+)') { throw "unexpected signed comment: $comment" }
        $version = $Matches[1]
        Write-Host "Signature OK: Torrente $version."
        $archive = "torrente-$version-x86_64-windows.zip"
        $line = Get-Content "$tmp\SHA256SUMS" | Where-Object { $_ -match "^([0-9a-f]{64})\s+\*?$([regex]::Escape($archive))$" } | Select-Object -First 1
        if (-not $line) { throw "$archive is not in the signed list" }
        $expected = ($line -split '\s+')[0]
        Write-Host "Downloading $archive..."
        Invoke-WebRequest -UseBasicParsing "$base/$archive" -OutFile "$tmp\$archive"
        $actual = (Get-FileHash -Algorithm SHA256 "$tmp\$archive").Hash.ToLowerInvariant()
        if ($actual -ne $expected) { throw "SHA-256 of $archive does not match the signed list. Nothing was installed." }
        Write-Host 'SHA-256 OK.'
        Expand-Archive -LiteralPath "$tmp\$archive" -DestinationPath "$tmp\x"
        $src = Join-Path "$tmp\x" "torrente-$version-x86_64-windows"
        foreach ($f in 'torrente.exe', 'i2pd.exe', 'certificates/reseed') {
            if (-not (Test-Path -LiteralPath (Join-Path $src $f))) { throw "unexpected archive layout ($f missing)" }
        }
        New-Item -ItemType Directory -Force -Path $dest | Out-Null
        $certs = Join-Path $dest 'certificates'
        if (Test-Path -LiteralPath $certs) { Remove-Item -LiteralPath $certs -Recurse -Force }
        Copy-Item -LiteralPath (Join-Path $src 'certificates') -Destination $certs -Recurse
        foreach ($f in Get-ChildItem -LiteralPath $src -File) {
            $target = Join-Path $dest $f.Name
            if (Test-Path -LiteralPath $target) {
                # A running .exe cannot be overwritten, but it can be renamed.
                Move-Item -LiteralPath $target -Destination "$target.old" -Force -ErrorAction SilentlyContinue
            }
            Copy-Item -LiteralPath $f.FullName -Destination $target -Force
        }
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        if (-not (($userPath -split ';') -contains $dest)) {
            $newPath = if ($userPath) { "$userPath;$dest" } else { $dest }
            [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
            $env:Path = "$env:Path;$dest"
            Write-Host "Added $dest to your PATH (new terminals pick it up)."
        }
        Write-Host ''
        Write-Host "Installed Torrente $version and i2pd in $dest."
        Write-Host "Run 'torrente' to start (a short assistant guides the first start), or 'torrente doctor'."
        Write-Host 'Some antivirus products flag i2pd.exe as a "potentially unwanted program" (it is a'
        Write-Host 'network router); the file is the official i2pd build, verified above.'
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

if ($env:TORRENTE_INSTALL_SELFTEST) {
    # Test hook: "file|signature|publickey" -> prints the trusted comment or the error.
    $f, $s, $k = $env:TORRENTE_INSTALL_SELFTEST -split '\|'
    try { Write-Output ("valid: " + (Test-TorrenteSignature $f $s $k)) } catch { Write-Output ("invalid: " + $_.Exception.Message) }
} else {
    try { Install-Torrente } catch { Write-Host "torrente install: $($_.Exception.Message)" -ForegroundColor Red }
}
