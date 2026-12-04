import { existsSync } from "node:fs"
import { resolve } from "node:path"
import { render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { describe, expect, it, vi } from "vitest"
import { AppRoot } from "@/App"
import { createMockClient, makeCatalogView } from "./mock-client"

describe("Catalog and Product Detail contracts", () => {
  it("filters products from the keyboard and exposes one selected filter", async () => {
    const user = userEvent.setup()
    render(<AppRoot client={createMockClient()} initialRoute="/catalog" />)

    const filters = await screen.findByRole("group", { name: "Tipo de produto" }, { timeout: 5000 })
    const suites = within(filters).getByRole("button", { name: "Pacotes Office" })
    expect(suites).toHaveAttribute("aria-pressed", "false")
    suites.focus()
    await user.keyboard(" ")
    expect(suites).toHaveAttribute("aria-pressed", "true")
    expect(within(filters).getByRole("button", { name: "Todos" })).toHaveAttribute("aria-pressed", "false")
    expect(screen.queryByRole("link", { name: "Visio", exact: true })).not.toBeInTheDocument()

    const apps = within(filters).getByRole("button", { name: "Aplicações" })
    apps.focus()
    await user.keyboard("{Enter}")
    expect(apps).toHaveAttribute("aria-pressed", "true")
    expect(suites).toHaveAttribute("aria-pressed", "false")
    expect(screen.getByRole("link", { name: "Visio", exact: true })).toBeInTheDocument()
    expect(screen.queryByRole("link", { name: "Office", exact: true })).not.toBeInTheDocument()
  })

  it("identifies the current installation step without making steps interactive", async () => {
    render(<AppRoot client={createMockClient()} initialRoute="/product/office-2024" />)

    const current = await screen.findByRole("listitem", { current: "step" }, { timeout: 5000 })
    expect(current).toHaveTextContent("Descarregar")
    expect(screen.getAllByRole("listitem", { current: "step" })).toHaveLength(1)
    expect(screen.queryByRole("button", { name: /Instalador oficial Microsoft/i })).not.toBeInTheDocument()
  })

  it("renders real catalog without slogan or middle dots and retains cache on refresh failure", async () => {
    const client = createMockClient({
      getCatalog: vi.fn(async () => makeCatalogView("Falha temporária de rede")),
    })
    render(<AppRoot client={client} initialRoute="/catalog" />)

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "Office", exact: true })).toBeInTheDocument()
    })
    expect(screen.getByText("Visio", { exact: true })).toBeInTheDocument()
    expect(screen.queryByText(/Office e Windows, à mão/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/·/)).not.toBeInTheDocument()
    expect(screen.queryByText(/Última verificação/i)).not.toBeInTheDocument()
    expect(screen.queryByRole("button", { name: /Detalhes técnicos/i })).not.toBeInTheDocument()
    expect(screen.queryByText("Fonte pública Massgrave")).not.toBeInTheDocument()
    expect(screen.getByRole("link", { name: "Fonte pública Massgrave" })).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Pacotes Office" })).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Minimizar" })).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Maximizar" })).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Fechar" })).toBeInTheDocument()
    expect(screen.getByText(/Falha temporária de rede/)).toBeInTheDocument()
  })

  it("exposes Windows Apps button on conflict when another edition is installed and keeps variant choice", async () => {
    const user = userEvent.setup()
    const client = createMockClient({
      getInventory: vi.fn(async () => ({
        observedAt: 100,
        products: [
          {
            productId: "office/365",
            editionId: "office/365/o365proplusretail/retail",
            sku: "O365ProPlusRetail",
            architecture: "x64",
            locale: "pt-pt",
            installPath: "C:\\Program Files\\Microsoft Office",
            packageVersion: "16.0.17928.20156",
            versionToReport: "16.0.17928.20114",
            includedInSuite: null,
            installation: "confirmed",
            license: "confirmed",
            evidence: ["HKLM\\C2R"],
          },
        ],
        windows: null,
      })),
      listDownloads: vi.fn(async () => [
        {
          id: "dl-done",
          variantId: "v-online-pt-x64",
          productId: "office-2024",
          editionId: "office-2024-proplus",
          installArchitecture: "x64",
          variant: makeCatalogView().snapshot!.variants["v-online-pt-x64"],
          catalogRevision: makeCatalogView().snapshot!.source,
          jobDir: "job-dl-done",
          fileName: "OfficeSetup.exe",
          phase: "completed",
          downloadedBytes: 100,
          totalBytes: 100,
          bytesPerSec: null,
          etag: null,
          lastModified: null,
          error: null,
          createdAt: 100,
          updatedAt: 100,
        },
      ]),
      checkSelectionConflict: vi.fn(async () => ({
        reason: "edition",
        installedSkus: ["O365ProPlusRetail"],
        installedArchitecture: "x64",
      })),
    })

    render(<AppRoot client={client} initialRoute="/product/office-2024" />)

    await waitFor(() => {
      expect(screen.getByText(/Já existe outra edição do Office instalada/)).toBeInTheDocument()
    })
    expect(screen.queryByText(/Instalação observada neste PC/)).not.toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Abrir Aplicações do Windows" }))
    expect(client.openWindowsAppsSettings).toHaveBeenCalledTimes(1)

    await user.click(screen.getByRole("link", { name: "Definições" }))
    expect(await screen.findByRole("heading", { name: "Definições" })).toBeInTheDocument()
    await user.click(screen.getByRole("combobox", { name: "Idioma" }))
    await user.click(await screen.findByRole("option", { name: "English" }))
    await user.click(await screen.findByRole("link", { name: "Catalog" }))
    await user.click(await screen.findByRole("link", { name: "Office", exact: true }))
    await waitFor(() => {
      expect(
        screen.getByText(
          "Another Office edition is already installed. Remove it in Windows Apps before installing this edition.",
        ),
      ).toBeInTheDocument()
    })
  })

  it("keeps Edition/Architecture/Media inside Opções avançadas and persists dual offline x86 choice", async () => {
    const user = userEvent.setup()
    const client = createMockClient()
    render(<AppRoot client={client} initialRoute="/product/office-2024" />)

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "Office 2024" })).toBeInTheDocument()
    })

    // Opções avançadas collapsed initially
    expect(screen.queryByText("Tipo de ficheiro")).not.toBeInTheDocument()

    await user.click(screen.getByRole("button", { name: /Opções avançadas/i }))
    expect(screen.getByText("Tipo de ficheiro")).toBeInTheDocument()

    await user.click(await screen.findByRole("radio", { name: /Imagem offline/i }))

    await user.click(await screen.findByRole("radio", { name: /32 bits/i }))

    await user.click(screen.getByRole("button", { name: /Descarregar/i }))
    expect(client.startDownload).toHaveBeenCalledWith("v-offline-pt-dual", "x86")
  })

  it("navigates from Library, preserves installation details, and shows single choices as text", async () => {
    const user = userEvent.setup()
    const view = makeCatalogView()
    const snap = view.snapshot!
    snap.locales["pt-pt"] = "Portuguese (Portugal) [pt-PT]"
    snap.products["office/365"] = { id: "office/365", family: "Office", generation: "365" }
    snap.editions["office/365/o365proplusretail/retail"] = {
      id: "office/365/o365proplusretail/retail",
      product_id: "office/365",
      sku: "O365ProPlusRetail",
      channel: "Retail",
      included_apps: ["Word", "Excel"],
      locales: ["pt-pt"],
    }
    snap.variants["v-o365-pt-x64"] = {
      id: "v-o365-pt-x64",
      edition_id: "office/365/o365proplusretail/retail",
      locale: "pt-pt",
      architecture: "x64",
      media: "online",
      url: "https://c2rsetup.officeapps.live.com/c2r/download.aspx?ProductreleaseID=O365ProPlusRetail",
      source_sha256: "a".repeat(64),
    }

    snap.products["visio/365"] = { id: "visio/365", family: "Visio", generation: "365" }
    snap.editions["visio/365/visioproretail/retail"] = {
      id: "visio/365/visioproretail/retail",
      product_id: "visio/365",
      sku: "VisioProRetail",
      channel: "Retail",
      included_apps: ["Visio", "OneDrive"],
      locales: ["pt-pt"],
    }
    snap.variants["v-visio365-pt-x64"] = {
      id: "v-visio365-pt-x64",
      edition_id: "visio/365/visioproretail/retail",
      locale: "pt-pt",
      architecture: "x64",
      media: "online",
      url: "https://c2rsetup.officeapps.live.com/c2r/download.aspx?ProductreleaseID=VisioProRetail",
      source_sha256: "a".repeat(64),
    }

    snap.products["word/2013"] = { id: "word/2013", family: "Word", generation: "2013" }
    snap.editions["word/2013/wordretail/retail"] = {
      id: "word/2013/wordretail/retail",
      product_id: "word/2013",
      sku: "WordRetail",
      channel: "Retail",
      included_apps: ["Word"],
      locales: ["pt-pt"],
    }
    snap.variants["v-word13-pt-x64"] = {
      id: "v-word13-pt-x64",
      edition_id: "word/2013/wordretail/retail",
      locale: "pt-pt",
      architecture: "x64",
      media: "online",
      url: "https://c2rsetup.officeapps.live.com/c2r/download.aspx?ProductreleaseID=WordRetail",
      source_sha256: "a".repeat(64),
    }

    const client = createMockClient({
      getCatalog: vi.fn(async () => view),
      listDownloads: vi.fn(async () => [
        {
          id: "dl-visio",
          variantId: "v-visio365-pt-x64",
          productId: "visio/365",
          editionId: "visio/365/visioproretail/retail",
          installArchitecture: "x64",
          variant: snap.variants["v-visio365-pt-x64"],
          catalogRevision: snap.source,
          jobDir: "job-dl-visio",
          fileName: "OfficeSetup.exe",
          phase: "completed",
          downloadedBytes: 100,
          totalBytes: 100,
          bytesPerSec: null,
          etag: null,
          lastModified: null,
          error: null,
          createdAt: 100,
          updatedAt: 100,
        },
      ]),
      getInventory: vi.fn(async () => ({
        observedAt: 100,
        products: [
          {
            productId: "office/365",
            editionId: "office/365/o365proplusretail/retail",
            sku: "O365ProPlusRetail",
            architecture: "x64",
            locale: "pt-pt",
            installPath: "C:\\Program Files\\Microsoft Office",
            packageVersion: "16.0.20625.20108",
            versionToReport: "16.0.20625.20108",
            includedInSuite: null,
            installation: "confirmed",
            license: "confirmed",
            evidence: ["HKLM\\C2R: O365ProPlusRetail"],
          },
          {
            productId: "word/2013",
            editionId: null,
            sku: null,
            architecture: "x64",
            locale: "pt-pt",
            installPath: "C:\\Program Files\\Microsoft Office",
            packageVersion: "16.0.20625.20108",
            versionToReport: "16.0.20625.20108",
            includedInSuite: "O365ProPlusRetail",
            installation: "confirmed",
            license: "confirmed",
            evidence: ["Incluído na suite O365ProPlusRetail"],
          },
        ],
        windows: null,
      })),
    })

    render(<AppRoot client={client} initialRoute="/activation" />)

    // Active download must NOT add Visio 365 to Biblioteca before installation
    const libLink = await screen.findByRole("link", { name: "Office 365" })
    expect(screen.queryByRole("link", { name: /Visio 365/i })).not.toBeInTheDocument()

    await user.click(libLink)
    expect(await screen.findByRole("heading", { name: "Office 365" })).toBeInTheDocument()
    expect(screen.queryByText("Preparar o download")).not.toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Reativar" })).toBeInTheDocument()

    // Catalog shows "Instalado" only for installed suite (never "Ativado" or "Word 2013"),
    // and classifies Visio 365 / Publisher 2021 under "Aplicações" (not "Pacotes Office")
    await user.click(screen.getByRole("link", { name: "Catálogo" }))
    expect(await screen.findByText("Instalado")).toBeInTheDocument()
    expect(screen.queryByText("Ativado")).not.toBeInTheDocument()

    await user.click(screen.getByRole("button", { name: "Pacotes Office" }))
    expect(screen.queryByRole("link", { name: "Visio", exact: true })).not.toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Aplicações" }))

    await user.click(await screen.findByRole("link", { name: "Visio", exact: true }))
    expect(await screen.findByRole("heading", { name: "Visio 365" })).toBeInTheDocument()
    expect(screen.getByText("OneDrive")).toBeInTheDocument()
    expect(screen.queryByText(/^office$/i)).not.toBeInTheDocument()

    expect(screen.queryByRole("combobox", { name: "Idioma" })).not.toBeInTheDocument()
    expect(screen.getByText("Portuguese (Portugal)")).toBeInTheDocument()
    expect(screen.queryByText(/\[pt-PT\]/)).not.toBeInTheDocument()

    expect(existsSync(resolve(process.cwd(), "public/products/publisher.svg"))).toBe(true)
    expect(existsSync(resolve(process.cwd(), "public/products/onedrive.svg"))).toBe(true)
  })
})
