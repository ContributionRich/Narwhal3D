// SPDX-License-Identifier: GPL-3.0-or-later
//! Layout pages (#1779, #1780): the pages of the document, in order, each with a name and a
//! size. In a `.3dm` file they are the page views of the viewport table; a page that was in
//! the opened file keeps every other setting it has there. What is on a page are objects of
//! the document ([`crate::Attributes::page`]): a page that has any is not copied, and deleted
//! only with its details (`details`).
use crate::{Document, Error, Id, Object, Result, Transaction};

/// One layout page.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutPage {
    pub id: Id,
    pub name: String,
    /// Width and height in millimetres.
    pub size_mm: [f64; 2],
    /// The view of the opened file this page comes from (index in its table).
    pub(crate) source: Option<u32>,
}

/// The largest side of a page: 100 m.
pub const MAX_SIDE_MM: f64 = 100_000.0;

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `name` as page `but` may have it: not empty, and no other page's, in any case.
fn free_name(pages: &[LayoutPage], name: &str, but: Option<usize>) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::new("refused: a layout needs a name"));
    }
    let mut others = pages.iter().enumerate().filter(|(k, _)| Some(*k) != but);
    if others.any(|(_, p)| same_name(&p.name, name)) {
        return Err(Error::new(format!(
            "refused: there is a layout \"{name}\" already"
        )));
    }
    Ok(name.to_string())
}

fn bare(page: &str, objects: usize, what: &str) -> Result<()> {
    match objects {
        0 => Ok(()),
        n => Err(Error::new(format!(
            "refused: {what} a layout with objects on it is not implemented yet, and \"{page}\" has {n}"
        ))),
    }
}

impl Document {
    /// The layout pages, in page order.
    pub fn layouts(&self) -> &[LayoutPage] {
        &self.layouts
    }

    /// The page called `name`, in any case.
    pub fn layout_named(&self, name: &str) -> Option<usize> {
        self.layouts
            .iter()
            .position(|p| same_name(&p.name, name.trim()))
    }

    /// The objects on `page`, in document order.
    pub fn objects_on(&self, page: Id) -> Vec<Id> {
        let on = |id: &Id| self.object(*id).is_some_and(|o| o.attributes.page == page);
        self.object_ids().iter().copied().filter(on).collect()
    }

    /// The layout page `o` is on. One the document does not have is none.
    pub fn page_of(&self, o: &Object) -> Option<Id> {
        let page = o.attributes.page;
        let known = page != Id::NIL && self.layouts.iter().any(|p| p.id == page);
        known.then_some(page)
    }

    /// "Page 1", or the first number after it that is free.
    pub fn next_layout_name(&self) -> String {
        let names = (1..).map(|n| format!("Page {n}"));
        let mut free = names.filter(|n| self.layout_named(n).is_none());
        free.next().expect("the numbers do not end")
    }
}

impl Transaction<'_> {
    fn change_layouts(
        &mut self,
        edit: impl FnOnce(&mut Vec<LayoutPage>) -> Result<()>,
    ) -> Result<()> {
        self.change_tables(|t| edit(&mut t.layouts))
    }

    /// Adds a page after the others.
    pub fn add_layout(&mut self, name: &str, size_mm: [f64; 2]) -> Result<Id> {
        if !size_mm.iter().all(|s| *s > 0.0 && *s <= MAX_SIDE_MM) {
            return Err(Error::new(
                "refused: a layout's width and height are above 0 and at most 100 m",
            ));
        }
        let id = Id::new_random();
        self.change_layouts(|pages| {
            pages.push(LayoutPage {
                id,
                name: free_name(pages, name, None)?,
                size_mm,
                source: None,
            });
            Ok(())
        })?;
        Ok(id)
    }

    /// Renames page `at` (a place in [`Document::layouts`], as below).
    pub fn rename_layout(&mut self, at: usize, name: &str) -> Result<()> {
        self.change_layouts(|pages| {
            let name = free_name(pages, name, Some(at))?;
            page(pages, at)?.name = name;
            Ok(())
        })
    }

    /// Moves page `at` to place `to`; the others keep their order.
    pub fn move_layout(&mut self, at: usize, to: usize) -> Result<()> {
        self.change_layouts(|pages| {
            page(pages, at)?;
            page(pages, to)?;
            let p = pages.remove(at);
            pages.insert(to, p);
            Ok(())
        })
    }

    /// Copies page `at` with its settings; the copy comes right after it.
    pub fn copy_layout(&mut self, at: usize, name: &str) -> Result<Id> {
        let id = Id::new_random();
        let on = self.objects_of_layout(at)?.len();
        self.change_layouts(|pages| {
            let mut copy = page(pages, at)?.clone();
            bare(&copy.name, on, "copying")?;
            copy.id = id;
            copy.name = free_name(pages, name, None)?;
            pages.insert(at + 1, copy);
            Ok(())
        })?;
        Ok(id)
    }

    /// Deletes page `at` with its details. One that has anything else stays.
    pub fn delete_layout(&mut self, at: usize) -> Result<()> {
        let on = self.objects_of_layout(at)?;
        let doc = self.document();
        let (details, rest): (Vec<Id>, Vec<Id>) = on.into_iter().partition(|id| doc.is_detail(*id));
        bare(&doc.layouts[at].name, rest.len(), "deleting")?;
        for id in details {
            self.delete_object(id)?;
        }
        self.change_layouts(|pages| {
            pages.remove(at);
            Ok(())
        })
    }

    fn objects_of_layout(&self, at: usize) -> Result<Vec<Id>> {
        let doc = self.document();
        let page = doc
            .layouts
            .get(at)
            .ok_or_else(|| Error::new("no such layout"))?;
        Ok(doc.objects_on(page.id))
    }
}

fn page(pages: &mut [LayoutPage], at: usize) -> Result<&mut LayoutPage> {
    pages
        .get_mut(at)
        .ok_or_else(|| Error::new("no such layout"))
}
