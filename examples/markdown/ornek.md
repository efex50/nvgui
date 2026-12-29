---
title: nvgui Markdown örneği
author: nvgui
date: 2026
---

# Başlık bir

Bu belge **kalın**, *eğik*, ~~üstü çizili~~ ve `satır içi kod` içerir.
Bağlantı: [ikinci başlığa git](#formüller) ve <https://example.org>.[^not]

## Kod

```python
def topla(a: int, b: int) -> int:
    return a + b  # renklendirilir
```

## Resim

![Renkli kareler](resim.png)

## Tablo

| Ad      | Adet | Fiyat |
|:--------|:----:|------:|
| Elma    |  3   |  12,5 |
| Armut   | 10   |   4,0 |

- [x] bitmiş görev
- [ ] bekleyen görev
  1. numaralı alt madde
  2. ikinci

> [!NOTE]
> Alıntı ve uyarı kutusu.

## Mermaid

```mermaid
graph TD
    A[Başla] --> B{Geçerli mi?}
    B -->|evet| C[Kaydet]
    B -->|hayır| D([Hata])
    D -.-> A
```

```mermaid
sequenceDiagram
    participant U as Kullanıcı
    participant S as Sunucu
    U->>S: istek
    S-->>U: yanıt
    Note over U,S: bitti
```

## Formüller

Satır içi $E = mc^2$ ve $\alpha_i \le \frac{\beta}{\sqrt{n}}$.

$$
\sum_{k=1}^{n} k = \frac{n(n+1)}{2}, \qquad \int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}
$$

$$
A = \begin{pmatrix} 1 & 0 \\ 0 & 1 \end{pmatrix}, \quad
f(x) = \begin{cases} x & \text{if } x \ge 0 \\ -x & \text{aksi halde} \end{cases}
$$

$$
\begin{aligned} (a+b)^2 &= a^2 + 2ab + b^2 \\ &\ge 4ab \end{aligned}
$$

$$
\left( \sum_{i} \mathbf{v}_i \right) \to \mathbb{R}^n
$$

[^not]: Dipnot metni.
