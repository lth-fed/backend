#let data = json("./data.json")
#let lang = data.language
#let sv = lang == "sv"

#set text(lang: lang)
#set document(title: if sv [Kvitto - #data.transaction_id] else [Receipt - #data.transaction_id])
#set par(justify: true)
#set page("a4")

#let format_currency(number) = {
  let precision = 2
  assert(precision > 0)
  let s = str(calc.round(number, digits: precision))
  let after_dot = s.find(regex("\..*"))
  if after_dot == none {
    s = s + "."
    after_dot = "."
  }
  for i in range(precision - after_dot.len() + 1) {
    s = s + "0"
  }

  if sv {
    s = s.replace(".", ",")
  }

  [#s SEK]
}
#let wares = data.wares.map(ware => {
  (
    if ware.name.starts-with("    ") [
      #grid(
        columns: (16pt, 1fr),
        [], ware.name.slice(4),
      )
    ] else { ware.name },
    [#str(calc.round((ware.tax - 1) * 100, digits: 2))%],
    format_currency(ware.amount / ware.tax / 100),
    format_currency(ware.amount / 100),
  )
})
#let wares-excl = data.wares.fold(0, (acc, ware) => acc + ware.amount / 100 / ware.tax)
#let wares-incl = data.wares.fold(0, (acc, ware) => acc + ware.amount / 100)
// The refund inherits the order's effective VAT rate (the wares mix).
#let effective-tax = if wares-excl != 0 { wares-incl / wares-excl } else { 1 }
#let refund-total = if data.refund_amount != none { data.refund_amount / 100 } else { 0 }
#let rows = if data.refund_amount != none {
  wares + ((
    if sv [Återbetalning] else [Refund],
    [#str(calc.round((effective-tax - 1) * 100, digits: 2))%],
    format_currency(-refund-total / effective-tax),
    format_currency(-refund-total),
  ),)
} else { wares }

#grid(
  columns: (1fr, auto),
  align(horizon)[
    = #if sv [Kvitto] else [Receipt]

    #if sv [Ordernummer] else [Order reference]: #data.transaction_id \
    #if sv [Orderdatum] else [Date of purchase]: #data.purchase_date \
    #if sv [Betalsätt] else [Payment provider]: #data.provider \
    #if sv [Betalreferens] else [Payment reference]: #data.payment_reference \
    #if data.refund_reference != none [#if sv [Returreferens] else [Refund reference]: #data.refund_reference] \
    #if data.refund_date != none [#if sv [Återbetalningsdatum] else [Refund date]: #data.refund_date] \

    #if data.customer_name != none [
      #if sv [Kund] else [Customer]: #data.customer_name
    ] \
    #if data.customer_id != none [
      #if sv [Kundnummer] else [Customer ID]: #data.customer_id
    ]
  ],
  if data.merchant_svg_icon != none [#image(bytes(data.merchant_svg_icon), format: "svg", width: 150pt)] else [],
)

#h(1cm)

#let tbl-vline() = [#table.vline(stroke: luma(80%))]

#align(center, table(
  columns: (auto, auto, auto, auto),
  align: (left, right, right, right),
  inset: 4pt,
  fill: (_, y) => if calc.odd(y) { luma(90%) } else { white },
  stroke: none,
  table.header(
    if sv [Produktnamn] else [Product name], tbl-vline(), if sv [Moms] else [VAT], tbl-vline(),
    if sv [Belopp exkl. moms] else [Cost (excl. VAT)], tbl-vline(), if sv [Belopp inkl. moms] else [Cost (incl. VAT)],
  ),
  table.hline(),
  ..rows.flatten(),
  table.hline(),
  if sv [Total] else [Total], [],
  format_currency(wares-excl - refund-total / effective-tax),
  format_currency(wares-incl - refund-total),
))

#align(bottom)[
  #line()
  #align(top, stack(
    dir: ltr,
    spacing: 1cm,
    [
      #data.merchant_name \
      #data.merchant_address
    ],
    [
      #if sv [Org.nr] else [Org.nr]: #data.merchant_org_id \
      #if sv [E-post] else [Email]: #data.merchant_email
    ],
  ))
]
