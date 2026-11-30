# Contratos do console usados pelo nova

1. Classe por reserva (XMemVirtualAlloc, graphics-memory-overview): proteção da GPU (NOACCESS 0x800, READONLY 0x1000,
   READWRITE 0x2000, EXECUTE 0x4000/0x8000/0x10000), COHERENT 0x20000 (onion), NOCACHE 0x40000, WC 0x400 e NOCACHE CPU
   fixados na reserva; o commit não muda.
2. Visibilidade CPU→GPU: memória não coerente exige flush do jogo antes da leitura da GPU (barreira de WC + flush de
   cache da GPU); na prática, o que a GPU vê é o escrito antes da submissão.
3. Visibilidade GPU→CPU: só depois de fence esperado pelo jogo.
4. CopyPageMappingsX / BatchX (fila de gráficos ou DMA): muda só as tabelas da GPU, na linha do tempo da GPU, com o
   pipeline drenado antes (salvo NO_HAZARD) e TLB limpo depois; CPU não muda. Pool registrado com RegisterPagePoolX
   (páginas travadas). Tipos de faixa: páginas crescentes, página constante, nula, pular.
5. Recurso = endereço: CreatePlacedResourceX em VA do jogo; views direto de VA (CreatePlacedShaderResourceViewX).
6. Constant buffer: alinhamento 16 B (PC: 256 B).
7. Filas: só uma de gráficos; compute/DMA por pipe; filas não são thread-safe (o jogo sincroniza).
8. Descritores: cópias de qualquer heap; leitura de heap visível pela CPU é WC (lenta) no console também.
