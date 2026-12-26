//! Structural projections of the JavaScript-owned page journal.
use super::fast_write::{OverlayDoc, PdfStore};
use super::*;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Serialize)]
pub struct Template {
    pub page: ObjectId,
    pub fields: BTreeMap<String, Field>,
    pub order: Vec<String>,
    #[serde(skip_serializing)]
    roots: Vec<ObjectId>,
    #[serde(skip_serializing)]
    owned: BTreeSet<ObjectId>,
}
fn name_entries(d: &Document, node: &Object, out: &mut Vec<(String, ObjectId)>) -> Result<()> {
    let node = resolved(d, node)?.as_dict()?;
    if let Ok(a) = node.get(b"Names").and_then(Object::as_array) {
        for pair in a.as_chunks::<2>().0 {
            out.push((text(d, &pair[0]), pair[1].as_reference()?));
        }
    }
    if let Ok(kids) = node.get(b"Kids").and_then(Object::as_array) {
        for kid in kids {
            name_entries(d, kid, out)?
        }
    }
    Ok(())
}
pub(super) fn template_names(d: &Document) -> Result<Vec<String>> {
    let Ok(tree) = d
        .catalog()?
        .get(b"Names")
        .and_then(|v| d.dereference(v).map(|(_, v)| v))
        .and_then(Object::as_dict)
        .and_then(|v| v.get(b"Templates"))
    else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    name_entries(d, tree, &mut entries)?;
    let mut names: Vec<String> = entries.into_iter().map(|(name, _)| name).collect();
    names.sort();
    names.dedup();
    Ok(names)
}
pub(super) fn templates(
    d: &Document,
    fields: &BTreeMap<String, Field>,
) -> Result<BTreeMap<String, Template>> {
    let mut result = BTreeMap::new();
    let Ok(tree) = d
        .catalog()?
        .get(b"Names")
        .and_then(|v| d.dereference(v).map(|(_, v)| v))
        .and_then(Object::as_dict)
        .and_then(|v| v.get(b"Templates"))
    else {
        return Ok(result);
    };
    let mut entries = Vec::new();
    name_entries(d, tree, &mut entries)?;
    let form = resolved(d, d.catalog()?.get(b"AcroForm")?)?.as_dict()?;
    let co_refs: Vec<ObjectId> = form
        .get(b"CO")
        .and_then(Object::as_array)
        .map(|a| a.iter().filter_map(|r| r.as_reference().ok()).collect())
        .unwrap_or_default();
    let mut widget_to_fields: HashMap<ObjectId, Vec<&str>> = HashMap::with_capacity(fields.len());
    for (n, f) in fields {
        for w in &f.widgets {
            widget_to_fields.entry(w.id).or_default().push(n.as_str());
        }
    }
    let mut visited = Vec::with_capacity(8);
    for (name, page) in entries {
        let pd = d.get_dictionary(page)?;
        let annots_obj = pd.get(b"Annots").ok().map(|v| resolved(d, v)).transpose()?;
        let annots = annots_obj
            .and_then(|v| v.as_array().ok())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut owned = BTreeSet::from([page]);
        let mut roots = BTreeSet::new();
        let mut widget_ids = HashSet::with_capacity(annots.len());
        let mut matched_names = HashSet::new();
        for annot in annots {
            let mut id = annot.as_reference()?;
            owned.insert(id);
            let dict = d.get_dictionary(id)?;
            if dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Widget") {
                continue;
            }
            widget_ids.insert(id);
            if let Some(names) = widget_to_fields.get(&id) {
                matched_names.extend(names.iter().copied());
            }
            visited.clear();
            loop {
                if visited.contains(&id) {
                    bail!("cyclic template field ancestry")
                };
                visited.push(id);
                owned.insert(id);
                let dict = d.get_dictionary(id)?;
                match dict.get(b"Parent").and_then(Object::as_reference) {
                    Ok(parent) => id = parent,
                    Err(_) => {
                        roots.insert(id);
                        break;
                    }
                }
            }
        }
        let mut tf = BTreeMap::new();
        for n in matched_names {
            let mut f = fields[n].clone();
            f.widgets.retain(|w| widget_ids.contains(&w.id));
            for w in &mut f.widgets {
                w.page = 0;
            }
            tf.insert(n.to_owned(), f);
        }
        let mut ids: HashMap<ObjectId, &str> = HashMap::with_capacity(tf.len());
        for f in tf.values() {
            ids.insert(f.id, f.name.as_str());
            for w in &f.widgets {
                ids.insert(w.id, f.name.as_str());
            }
        }
        let order: Vec<String> = co_refs
            .iter()
            .filter_map(|id| ids.get(id).map(|name| (*name).to_owned()))
            .collect();
        result.insert(
            name,
            Template {
                page,
                fields: tf,
                order,
                roots: roots.into_iter().collect(),
                owned,
            },
        );
    }
    Ok(result)
}
fn form_id<D: PdfStore>(d: &D) -> Result<ObjectId> {
    Ok(d.catalog()?.get(b"AcroForm")?.as_reference()?)
}
fn page_root<D: PdfStore>(d: &D) -> Result<ObjectId> {
    Ok(d.catalog()?.get(b"Pages")?.as_reference()?)
}
fn array<D: PdfStore>(d: &D, dict: ObjectId, key: &[u8]) -> Result<Vec<Object>> {
    Ok(d.get_dictionary(dict)?
        .get(key)
        .ok()
        .map(|v| resolved_in(d, v))
        .transpose()?
        .and_then(|v| v.as_array().ok())
        .cloned()
        .unwrap_or_default())
}
fn inherited_page<D: PdfStore>(d: &D, id: ObjectId) -> Result<Dictionary> {
    let mut page = d.get_dictionary(id)?.clone();
    let mut next = page.get(b"Parent").and_then(Object::as_reference).ok();
    let mut seen = BTreeSet::new();
    while let Some(id) = next {
        if !seen.insert(id) {
            bail!("cyclic page ancestry")
        };
        let parent = d.get_dictionary(id)?;
        for key in [b"Resources".as_slice(), b"MediaBox", b"CropBox", b"Rotate"] {
            if !page.has(key) {
                if let Ok(v) = parent.get(key) {
                    page.set(key, v.clone());
                }
            }
        }
        next = parent.get(b"Parent").and_then(Object::as_reference).ok();
    }
    Ok(page)
}
fn install_pages<D: PdfStore>(d: &mut D, pages: &[ObjectId]) -> Result<()> {
    let root = page_root(d)?;
    for id in pages {
        let mut pd = inherited_page(d, *id)?;
        pd.set("Parent", root);
        pd.set("Type", "Page");
        d.set_object(*id, Object::Dictionary(pd));
    }
    let root = d.get_dictionary_mut(root)?;
    root.set(
        "Kids",
        pages
            .iter()
            .map(|id| Object::Reference(*id))
            .collect::<Vec<_>>(),
    );
    root.set("Count", pages.len() as i64);
    Ok(())
}
fn prune_fields<D: PdfStore>(d: &mut D, removed: &BTreeSet<ObjectId>) -> Result<()> {
    // Prune only form ownership edges. Shared actions/resources and named templates remain intact.
    fn prune<D: PdfStore>(
        d: &mut D,
        r: &Object,
        removed: &BTreeSet<ObjectId>,
        seen: &mut BTreeSet<ObjectId>,
    ) -> Result<bool> {
        let id = r.as_reference()?;
        if removed.contains(&id) {
            return Ok(false);
        }
        if !seen.insert(id) {
            bail!("cyclic form hierarchy")
        }
        let kids = array(d, id, b"Kids")?;
        if kids.is_empty() {
            return Ok(true);
        }
        let mut retained = Vec::new();
        for child in kids {
            if prune(d, &child, removed, seen)? {
                retained.push(child)
            }
        }
        d.get_dictionary_mut(id)?.set("Kids", retained.clone());
        Ok(!retained.is_empty())
    }
    let form = form_id(d)?;
    let mut roots = Vec::new();
    let mut seen = BTreeSet::new();
    for r in array(d, form, b"Fields")? {
        if prune(d, &r, removed, &mut seen)? {
            roots.push(r)
        }
    }
    let co: Vec<_> = array(d, form, b"CO")?
        .into_iter()
        .filter(|r| {
            r.as_reference()
                .map(|id| !removed.contains(&id))
                .unwrap_or(false)
        })
        .collect();
    d.get_dictionary_mut(form)?.set("Fields", roots);
    d.get_dictionary_mut(form)?.set("CO", co);
    Ok(())
}

fn logical_field<D: PdfStore>(d: &mut D, f: &mut Field) -> Result<ObjectId> {
    let old = f.id;
    let source = d.get_dictionary(old)?.clone();
    if source.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Widget") {
        return Ok(old);
    }
    let mut parent = source.clone();
    for key in [
        "Type",
        "Subtype",
        "Rect",
        "P",
        "AP",
        "AS",
        "F",
        "BS",
        "MK",
        "H",
        "A",
        "Border",
        "OC",
        "StructParent",
        "NM",
        "M",
        "C",
    ] {
        parent.remove(key.as_bytes());
    }
    parent.set("Kids", vec![Object::Reference(old)]);
    let new = d.add_object(parent);
    let holder = source
        .get(b"Parent")
        .and_then(Object::as_reference)
        .unwrap_or(form_id(d)?);
    let key = if source.has(b"Parent") {
        b"Kids".as_slice()
    } else {
        b"Fields".as_slice()
    };
    let replaced: Vec<_> = array(d, holder, key)?
        .into_iter()
        .map(|r| {
            if r.as_reference().ok() == Some(old) {
                Object::Reference(new)
            } else {
                r
            }
        })
        .collect();
    d.get_dictionary_mut(holder)?.set(key, replaced);
    let original = d.get_dictionary_mut(old)?;
    for key in [
        "FT", "Ff", "T", "TU", "TM", "V", "DV", "DA", "Q", "Opt", "I", "AA",
    ] {
        original.remove(key.as_bytes());
    }
    original.set("Parent", new);
    // Field actions belong to the logical field; the annotation retains its /A action.
    let form = form_id(d)?;
    let co: Vec<_> = array(d, form, b"CO")?
        .into_iter()
        .map(|r| {
            if r.as_reference().ok() == Some(old) {
                Object::Reference(new)
            } else {
                r
            }
        })
        .collect();
    d.get_dictionary_mut(form)?.set("CO", co);
    f.id = new;
    Ok(new)
}
fn shared_spawn<D: PdfStore>(
    d: &mut D,
    fields: &mut BTreeMap<String, Field>,
    pages: &mut Vec<ObjectId>,
    template: &Template,
    template_name: &str,
    index: usize,
) -> Result<()> {
    let page = d.new_object_id();
    let mut pd = inherited_page(d, template.page)?;
    let old_annots = array(d, template.page, b"Annots")?;
    let mut new_annots = Vec::new();
    for f in fields.values_mut() {
        for w in &mut f.widgets {
            if w.page >= index as i32 {
                w.page += 1
            }
        }
    }
    let owners: BTreeMap<_, _> = template
        .fields
        .iter()
        .flat_map(|(n, f)| f.widgets.iter().map(move |w| (w.id, n.clone())))
        .collect();
    for annot in old_annots {
        let old = annot.as_reference()?;
        let mut widget = d.get_dictionary(old)?.clone();
        let new = d.new_object_id();
        if let Some(name) = owners.get(&old) {
            let f = fields
                .get_mut(name)
                .context("shared template field missing")?;
            let parent = logical_field(d, f)?;
            // The new widget inherits the field value and options, not a duplicated field name.
            for key in [
                "FT", "Ff", "T", "TU", "TM", "V", "DV", "DA", "Q", "Opt", "I", "Kids", "AA",
            ] {
                widget.remove(key.as_bytes());
            }
            widget.set("Parent", parent);
            let mut kids = array(d, parent, b"Kids")?;
            kids.push(new.into());
            d.get_dictionary_mut(parent)?.set("Kids", kids);
            let mut metadata = template.fields[name]
                .widgets
                .iter()
                .find(|w| w.id == old)
                .unwrap()
                .clone();
            metadata.id = new;
            metadata.page = index as i32;
            f.widgets.push(metadata);
        }
        widget.set("P", page);
        d.set_object(new, Object::Dictionary(widget));
        new_annots.push(Object::Reference(new));
    }
    pd.set("Type", "Page");
    pd.set(
        "TemplateInstantiated",
        Object::Name(template_name.as_bytes().to_vec()),
    );
    pd.set("Parent", page_root(d)?);
    pd.set("Annots", new_annots);
    d.set_object(page, Object::Dictionary(pd));
    pages.insert(index, page);
    install_pages(d, pages)?;
    Ok(())
}
impl Pdf {
    pub(super) fn structure_projection_overlay(
        &self,
        state: &Value,
    ) -> Result<(OverlayDoc<'_>, Cow<'_, BTreeMap<String, Field>>)> {
        let mut doc = OverlayDoc::new(&self.doc);
        let ops = state["__structure"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if ops.is_empty() {
            return Ok((doc, Cow::Borrowed(&self.fields)));
        }
        let mut fields = self.fields.clone();
        self.apply_structure_ops(&mut doc, &mut fields, ops)?;
        Ok((doc, Cow::Owned(fields)))
    }

    #[cfg(test)]
    pub(super) fn structure_projection(
        &self,
        state: &Value,
    ) -> Result<(Document, BTreeMap<String, Field>)> {
        let mut doc = self.doc.clone();
        let mut fields = self.fields.clone();
        let ops = state["__structure"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        self.apply_structure_ops(&mut doc, &mut fields, ops)?;
        Ok((doc, fields))
    }

    fn apply_structure_ops<D: PdfStore>(
        &self,
        doc: &mut D,
        fields: &mut BTreeMap<String, Field>,
        ops: &[Value],
    ) -> Result<()> {
        let mut pages: Vec<_> = doc.get_pages().into_values().collect();
        for op in ops {
            match op["op"].as_str().unwrap_or("") {
                "spawn" => {
                    let name = op["template"].as_str().context("spawn template name")?;
                    let templates = self.templates()?;
                    let t = templates
                        .get(name)
                        .with_context(|| format!("unknown template {name}"))?;
                    let index = op["index"].as_u64().context("spawn index")? as usize;
                    if index > pages.len() {
                        bail!("spawn page index out of range")
                    }
                    let rename = op["rename"].as_bool().unwrap_or(true);
                    if !rename {
                        shared_spawn(doc, fields, &mut pages, t, name, index)?;
                        continue;
                    }
                    let mut map = HashMap::new();
                    for id in &t.owned {
                        map.insert(*id, doc.new_object_id());
                    }
                    for id in &t.owned {
                        let mut dict = if *id == t.page {
                            inherited_page(&self.doc, *id)?
                        } else {
                            self.doc.get_dictionary(*id)?.clone()
                        };
                        if let Ok(kids) = dict.get(b"Kids").and_then(Object::as_array) {
                            dict.set(
                                "Kids",
                                kids.iter()
                                    .filter_map(|r| {
                                        r.as_reference()
                                            .ok()
                                            .and_then(|id| map.get(&id))
                                            .map(|id| Object::Reference(*id))
                                    })
                                    .collect::<Vec<_>>(),
                            );
                        }
                        for key in [b"Parent".as_slice(), b"P"] {
                            if let Ok(old) = dict.get(key).and_then(Object::as_reference) {
                                if let Some(new) = map.get(&old) {
                                    dict.set(key, *new);
                                }
                            }
                        }
                        if dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Widget") {
                            dict.set("P", map[&t.page]);
                        }
                        if *id == t.page {
                            dict.set("Type", "Page");
                            // Reader permits deleting spawned form pages. Preserve
                            // their named-template origin across save/reopen too.
                            dict.set(
                                "TemplateInstantiated",
                                Object::Name(name.as_bytes().to_vec()),
                            );
                            dict.set("Parent", page_root(doc)?);
                            dict.set(
                                "Annots",
                                array(&self.doc, t.page, b"Annots")?
                                    .into_iter()
                                    .map(|r| r.as_reference().map(|id| Object::Reference(map[&id])))
                                    .collect::<std::result::Result<Vec<_>, _>>()?,
                            );
                        }
                        doc.set_object(map[id], Object::Dictionary(dict));
                    }
                    let form = form_id(doc)?;
                    let mut top = array(doc, form, b"Fields")?;
                    if rename && !t.roots.is_empty() {
                        let parent_name = format!("P{index}");
                        let existing =
                            top.iter().filter_map(|r| r.as_reference().ok()).find(|id| {
                                doc.get_dictionary(*id)
                                    .ok()
                                    .and_then(|d| d.get(b"T").ok())
                                    .map(|v| text_in(doc, v))
                                    == Some(parent_name.clone())
                            });
                        let parent=existing.unwrap_or_else(||doc.add_object(dictionary!{"T"=>Object::string_literal(parent_name.as_str()),"Kids"=>Vec::<Object>::new()}));
                        if existing.is_none() {
                            top.push(parent.into())
                        }
                        let cloned_roots: Vec<_> = t
                            .roots
                            .iter()
                            .map(|id| Object::Reference(map[id]))
                            .collect();
                        let group=doc.add_object(dictionary!{"T"=>Object::string_literal(name),"Parent"=>parent,"Kids"=>cloned_roots});
                        let mut kids = array(doc, parent, b"Kids")?;
                        kids.push(group.into());
                        doc.get_dictionary_mut(parent)?.set("Kids", kids);
                        for root in &t.roots {
                            doc.get_dictionary_mut(map[root])?.set("Parent", group);
                        }
                    }
                    doc.get_dictionary_mut(form)?.set("Fields", top);
                    let mut co = array(doc, form, b"CO")?;
                    let original_co = array(&self.doc, form_id(&self.doc)?, b"CO")?;
                    let added: Vec<_> = original_co
                        .iter()
                        .filter_map(|r| {
                            r.as_reference()
                                .ok()
                                .and_then(|id| map.get(&id))
                                .copied()
                                .map(Object::Reference)
                        })
                        .collect();
                    co.extend(added);
                    doc.get_dictionary_mut(form)?.set("CO", co);
                    for f in fields.values_mut() {
                        for w in &mut f.widgets {
                            if w.page >= index as i32 {
                                w.page += 1
                            }
                        }
                    }
                    for (n, f) in &t.fields {
                        let mut f = f.clone();
                        f.name = format!("P{index}.{name}.{n}");
                        f.id = map[&f.id];
                        for w in &mut f.widgets {
                            w.id = map[&w.id];
                            w.page = index as i32;
                        }
                        if fields.insert(f.name.clone(), f).is_some() {
                            bail!("duplicate spawned field name")
                        }
                    }
                    pages.insert(index, map[&t.page]);
                    install_pages(doc, &pages)?;
                }
                "deletePages" => {
                    let start = op["start"].as_u64().context("delete start")? as usize;
                    let end = op["end"].as_u64().context("delete end")? as usize;
                    if start > end || end >= pages.len() || end - start + 1 >= pages.len() {
                        bail!("invalid page deletion")
                    }
                    let mut removed = BTreeSet::new();
                    fields.retain(|_, f| {
                        let had_widgets = !f.widgets.is_empty();
                        f.widgets.retain_mut(|w| {
                            if (start as i32..=end as i32).contains(&w.page) {
                                removed.insert(w.id);
                                false
                            } else {
                                if w.page > end as i32 {
                                    w.page -= (end - start + 1) as i32
                                }
                                true
                            }
                        });
                        if had_widgets && f.widgets.is_empty() {
                            removed.insert(f.id);
                            false
                        } else {
                            true
                        }
                    });
                    pages.drain(start..=end);
                    prune_fields(doc, &removed)?;
                    install_pages(doc, &pages)?;
                }
                "removeField" => {
                    let name = op["name"].as_str().context("remove name")?;
                    let mut removed = BTreeSet::new();
                    fields.retain(|n, f| {
                        if n == name || n.starts_with(&format!("{name}.")) {
                            removed.insert(f.id);
                            removed.extend(f.widgets.iter().map(|w| w.id));
                            false
                        } else {
                            true
                        }
                    });
                    for page in &pages {
                        let retained: Vec<_> = array(doc, *page, b"Annots")?
                            .into_iter()
                            .filter(|r| {
                                r.as_reference()
                                    .map(|id| !removed.contains(&id))
                                    .unwrap_or(false)
                            })
                            .collect();
                        doc.get_dictionary_mut(*page)?.set("Annots", retained);
                    }
                    prune_fields(doc, &removed)?;
                }
                other => bail!("unsupported structural operation {other}"),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Pdf {
        let mut doc = Document::new();
        let root = doc.new_object_id();
        let form = doc.new_object_id();
        let pages = doc.new_object_id();
        let content = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let page=doc.add_object(dictionary!{"Type"=>"Page","Parent"=>pages,"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],"Resources"=>dictionary!{},"Contents"=>content});
        let template=doc.add_object(dictionary!{"Type"=>"Template","Parent"=>pages,"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],"Resources"=>dictionary!{},"Contents"=>content});
        let base=doc.add_object(dictionary!{"Type"=>"Annot","Subtype"=>"Widget","FT"=>"Tx","T"=>Object::string_literal("A"),"V"=>Object::string_literal("1"),"Rect"=>vec![1.into(),1.into(),20.into(),20.into()],"P"=>page});
        let parent = doc.new_object_id();
        let field=doc.add_object(dictionary!{"Type"=>"Annot","Subtype"=>"Widget","FT"=>"Tx","T"=>Object::string_literal("Str"),"V"=>Object::string_literal("0"),"Rect"=>vec![1.into(),1.into(),20.into(),20.into()],"P"=>template,"Parent"=>parent,"AA"=>dictionary!{"C"=>dictionary!{"S"=>"JavaScript","JS"=>Object::string_literal("event.value=10;")}}});
        doc.set_object(
            parent,
            dictionary! {"T"=>Object::string_literal("Comp"),"Kids"=>vec![field.into()]},
        );
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![Object::Reference(base)]);
        doc.get_dictionary_mut(template)
            .unwrap()
            .set("Annots", vec![Object::Reference(field)]);
        doc.set_object(
            pages,
            dictionary! {"Type"=>"Pages","Count"=>1,"Kids"=>vec![page.into()]},
        );
        doc.set_object(
            form,
            dictionary! {"Fields"=>vec![base.into(),parent.into()],"CO"=>vec![field.into()]},
        );
        doc.set_object(root,dictionary!{"Type"=>"Catalog","Pages"=>pages,"AcroForm"=>form,"Names"=>dictionary!{"Templates"=>dictionary!{"Names"=>vec![Object::string_literal("AScomp"),template.into()]}}});
        doc.trailer.set("Root", root);
        let mut fields = BTreeMap::new();
        let pm = BTreeMap::from([(base, 0)]);
        for id in [base, parent] {
            walk(&doc, &id.into(), "", &Dictionary::new(), &pm, &mut fields).unwrap();
        }
        let template_names = template_names(&doc).unwrap();
        Pdf {
            doc,
            fields,
            template_names,
            scripts: vec![],
            order: vec![],
            info: json!({}),
            bookmarks: json!({}),
            path: PathBuf::new(),
            caches: Default::default(),
        }
    }
    #[test]
    fn spawned_page_origin_survives_serialization_for_both_field_modes() {
        for rename in [false, true] {
            let pdf = fixture();
            let (mut doc, _) = pdf
                .structure_projection(&json!({"__structure":[{
                    "op":"spawn","template":"AScomp","index":1,"rename":rename
                }]}))
                .unwrap();
            let mut bytes = Vec::new();
            doc.save_to(&mut bytes).unwrap();
            let reopened = Document::load_mem(&bytes).unwrap();
            let pages = reopened.get_pages();
            assert!(reopened
                .get_dictionary(pages[&1])
                .unwrap()
                .get(b"TemplateInstantiated")
                .is_err());
            assert_eq!(
                reopened
                    .get_dictionary(pages[&2])
                    .unwrap()
                    .get(b"TemplateInstantiated")
                    .unwrap()
                    .as_name()
                    .unwrap(),
                b"AScomp"
            );
            assert!(pdf
                .doc
                .get_dictionary(pdf.templates().unwrap()["AScomp"].page)
                .unwrap()
                .get(b"TemplateInstantiated")
                .is_err());
        }
    }
    #[test]
    fn spawned_field_ownership_and_calculation_references() {
        let pdf = fixture();
        let original = pdf.templates().unwrap()["AScomp"].fields["Comp.Str"].id;
        let (doc,fields)=pdf.structure_projection(&json!({"__structure":[{"op":"spawn","template":"AScomp","index":1,"rename":true}]})).unwrap();
        let f = &fields["P1.AScomp.Comp.Str"];
        assert_ne!(f.id, original);
        assert_eq!(f.widgets[0].page, 1);
        let page = doc.get_pages()[&2];
        assert_eq!(
            doc.get_dictionary(f.widgets[0].id)
                .unwrap()
                .get(b"P")
                .unwrap()
                .as_reference()
                .unwrap(),
            page
        );
        let co = array(&doc, form_id(&doc).unwrap(), b"CO").unwrap();
        assert!(co.contains(&Object::Reference(f.id)));
        assert_eq!(co.len(), 2);
        assert_eq!(pdf.doc.get_pages().len(), 1);
        assert_eq!(
            text(
                &doc,
                doc.get_dictionary(original).unwrap().get(b"V").unwrap()
            ),
            "0"
        );
    }
    #[test]
    fn deleting_a_spawned_page_prunes_fields_and_updates_surviving_pages() {
        let pdf = fixture();
        let (doc,fields)=pdf.structure_projection(&json!({"__structure":[{"op":"spawn","template":"AScomp","index":1,"rename":true},{"op":"spawn","template":"AScomp","index":2,"rename":true},{"op":"deletePages","start":1,"end":1}]})).unwrap();
        assert!(!fields.contains_key("P1.AScomp.Comp.Str"));
        assert_eq!(fields["P2.AScomp.Comp.Str"].widgets[0].page, 1);
        assert_eq!(doc.get_pages().len(), 2);
        let mut canonical = BTreeMap::new();
        for r in array(&doc, form_id(&doc).unwrap(), b"Fields").unwrap() {
            walk(
                &doc,
                &r,
                "",
                &Dictionary::new(),
                &BTreeMap::new(),
                &mut canonical,
            )
            .unwrap();
        }
        assert!(canonical.contains_key("P2.AScomp.Comp.Str"));
        assert!(!canonical.contains_key("P1.AScomp.Comp.Str"));
        assert_eq!(array(&doc, form_id(&doc).unwrap(), b"CO").unwrap().len(), 2);
    }
    #[test]
    fn shared_template_widgets_retain_one_logical_value_and_survive_deletion() {
        let pdf = fixture();
        let original = pdf.fields["Comp.Str"].id;
        let (doc,fields)=pdf.structure_projection(&json!({"__structure":[{"op":"spawn","template":"AScomp","index":1,"rename":false},{"op":"spawn","template":"AScomp","index":2,"rename":false},{"op":"deletePages","start":1,"end":1}]})).unwrap();
        assert_eq!(fields.len(), pdf.fields.len());
        let f = &fields["Comp.Str"];
        assert_ne!(f.id, original);
        assert_eq!(f.widgets.len(), 2);
        assert_eq!(f.widgets[1].page, 1);
        assert_eq!(array(&doc, f.id, b"Kids").unwrap().len(), 2);
        assert_eq!(
            array(&doc, form_id(&doc).unwrap(), b"CO").unwrap(),
            vec![Object::Reference(f.id)]
        );
        assert_eq!(
            text(&doc, doc.get_dictionary(f.id).unwrap().get(b"V").unwrap()),
            "0"
        );
    }

    #[test]
    fn templates_match_only_template_widgets_and_handle_shared_widget_ids() {
        let pdf = fixture();
        let tpl_map = pdf.templates().unwrap();
        let tpl = &tpl_map["AScomp"];
        assert!(tpl.fields.contains_key("Comp.Str"));
        assert!(pdf.fields.contains_key("A"));
        assert!(!tpl.fields.contains_key("A"));
        assert_eq!(tpl.fields["Comp.Str"].widgets[0].page, 0);

        // Simulate two field entries sharing the same widget ObjectId.
        let mut fields = pdf.fields.clone();
        let mut alias = fields["Comp.Str"].clone();
        alias.name = "Comp.StrAlias".into();
        fields.insert(alias.name.clone(), alias);
        let parsed = templates(&pdf.doc, &fields).unwrap();
        assert!(parsed["AScomp"].fields.contains_key("Comp.Str"));
        assert!(parsed["AScomp"].fields.contains_key("Comp.StrAlias"));
    }
}
