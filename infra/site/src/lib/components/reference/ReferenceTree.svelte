<script lang="ts">
    // The reference's navigation in the shared sidebar (SideTree), the same component as the docs: the reference's own
    // pages, then each package with its areas, their classes and the area's types page.
    import type { ReferenceNav } from "#lib/reference/model.ts";
    import SideTree, { type TreeSection } from "../layout/SideTree.svelte";

    // `nav` is missing on an error page inside the reference (the menu sheet still renders): the tree is then empty.
    let { nav, current, sheet = false }: { nav?: ReferenceNav; current: string; sheet?: boolean } = $props();

    const sections = $derived<TreeSection[]>(
        !nav
            ? []
            : [
                  {
                      id: "reference",
                      label: "API reference",
                      fixed: true,
                      items: [
                          { href: "/reference", label: "Overview" },
                          ...nav.pages
                              .filter((d) => d.href === "/reference/concepts")
                              .map((d) => ({ href: d.href, label: d.label })),
                          { href: "/reference/errors", label: "Errors" },
                          ...nav.pages
                              .filter((d) => d.href !== "/reference/concepts")
                              .map((d) => ({ href: d.href, label: d.label })),
                      ],
                  },
                  ...nav.packages.map((pkg) => ({
                      id: pkg.id,
                      label: pkg.name,
                      mono: true,
                      items: pkg.areas
                          .filter((area) => area.classes.length || area.types)
                          .map((area) => ({
                              id: area.id,
                              label: area.title,
                              links: [
                                  ...area.classes.map((c) => ({ href: c.href, label: c.href, html: c.html })),
                                  ...(area.types ? [{ href: area.types, label: "Types" }] : []),
                              ],
                          })),
                  })),
              ],
    );
</script>

<SideTree {sections} {current} scope="reference" label="API reference" {sheet} />
